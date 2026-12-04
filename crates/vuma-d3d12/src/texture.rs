// SPDX-License-Identifier: MPL-2.0

use crate::{
    invalid_reply, run_worker, run_worker_conversation_with_progress, run_worker_with_reply_limit,
    shared::{
        shader_allocation_bytes, shared_line, staging_allocation_bytes, validate_write_handoff,
    },
};
use std::{
    io::{self, BufRead, BufReader, Write},
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};
use vuma_core::texture::{Bc1Layout, Rect, Rgba8Layout};

pub struct Completed {
    pub debug_layer: bool,
    pub row_pitch: usize,
    pub verified_bytes: usize,
    pub patched: Vec<u8>,
}

/// Resident allocation sizes for one graphics submission. Upload and
/// readback staging are accounted for separately by DXGI.
pub struct GraphicsAllocationBudget {
    pub target: u64,
    pub sampled_texture: u64,
    pub shader_buffers: u64,
}

/// Shared resident and staging limits for overlapping graphics submissions.
/// Each submission must follow the transfer ordering of `graphics_staging_bytes`.
pub struct GraphicsBudgetPool {
    resident_cap: u64,
    staging_cap: u64,
    used: Mutex<(u64, u64)>,
}

/// A pending or active submission's memory charge.
#[must_use = "retain the charge until retirement is confirmed or publication is ruled out"]
pub struct GraphicsReservation<'a> {
    pool: &'a GraphicsBudgetPool,
    resident: u64,
    staging: u64,
}

impl GraphicsBudgetPool {
    pub fn new(resident_cap: u64, staging_cap: u64) -> Self {
        Self {
            resident_cap,
            staging_cap,
            used: Mutex::new((0, 0)),
        }
    }

    /// Return the resident and staging bytes currently reserved, including
    /// charges retained after an unconfirmed retirement.
    pub fn used_bytes(&self) -> (u64, u64) {
        *self.used.lock().expect("graphics budget lock")
    }

    /// Reserve both allowances atomically, before publishing any allocation.
    pub fn reserve(
        &self,
        plan: &GraphicsAllocationBudget,
        staging: u64,
    ) -> io::Result<GraphicsReservation<'_>> {
        let denied = || io::Error::new(io::ErrorKind::WouldBlock, "graphics budget unavailable");
        let resident = plan
            .target
            .checked_add(plan.sampled_texture)
            .and_then(|bytes| bytes.checked_add(plan.shader_buffers))
            .ok_or_else(denied)?;
        let mut used = self.used.lock().expect("graphics budget lock");
        let next_resident = used
            .0
            .checked_add(resident)
            .filter(|&bytes| bytes <= self.resident_cap)
            .ok_or_else(denied)?;
        let next_staging = used
            .1
            .checked_add(staging)
            .filter(|&bytes| bytes <= self.staging_cap)
            .ok_or_else(denied)?;
        *used = (next_resident, next_staging);
        Ok(GraphicsReservation {
            pool: self,
            resident,
            staging,
        })
    }
}

impl GraphicsReservation<'_> {
    /// Consume the charge after all lease retirements are confirmed, or
    /// when no lease was published. Abandoning a charge without this call
    /// keeps both allowances reserved for the lifetime of the pool.
    pub fn release(self) {
        let mut used = self.pool.used.lock().expect("graphics budget lock");
        used.0 -= self.resident;
        used.1 -= self.staging;
    }
}

#[cfg(test)]
mod graphics_budget_tests {
    use super::*;

    #[test]
    fn overlapping_frames_reserve_both_limits_until_retirement() {
        let pool = GraphicsBudgetPool::new(500, 300);
        let plan = GraphicsAllocationBudget {
            target: 100,
            sampled_texture: 50,
            shader_buffers: 50,
        };
        let first = pool.reserve(&plan, 200).unwrap();
        assert_eq!(pool.used_bytes(), (200, 200));
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    assert!(matches!(pool.reserve(&plan, 101), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
                    let second = pool.reserve(&plan, 100).unwrap();
                    assert!(matches!(pool.reserve(&plan, 0), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
                    second.release();
                })
                .join()
                .unwrap();
        });
        first.release();
        assert_eq!(pool.used_bytes(), (0, 0));
        {
            let _unconfirmed = pool.reserve(&plan, 300).unwrap();
        }
        assert!(matches!(pool.reserve(&plan, 1), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
        assert_eq!(pool.used_bytes(), (200, 300));
    }
}

/// Plan one RGBA32F render target, an optional RGBA8 input texture, and
/// shader-capable buffers under one cap before admitting any resource.
/// Use the same adapter and the same resource shapes for the actual leases.
pub fn plan_graphics_allocations(
    texture_worker: &Path,
    shared_worker: &Path,
    target: [usize; 2],
    sampled_texture: Option<[usize; 2]>,
    buffer_lengths: &[usize],
    cap: u64,
) -> io::Result<GraphicsAllocationBudget> {
    validate_graphics_shapes(target, sampled_texture, buffer_lengths)?;
    let denied = || {
        io::Error::new(
            io::ErrorKind::WouldBlock,
            "graphics allocations exceed the resident cap",
        )
    };
    let target = probe_graphics_texture(texture_worker, "--float-target-allocation-size", target)?;
    let sampled_texture = match sampled_texture {
        Some(shape) => probe_graphics_texture(texture_worker, "--sample-allocation-size", shape)?,
        None => 0,
    };
    let mut remaining = cap
        .checked_sub(target)
        .and_then(|bytes| bytes.checked_sub(sampled_texture))
        .ok_or_else(denied)?;
    let before_buffers = remaining;
    for &length in buffer_lengths {
        remaining = remaining
            .checked_sub(shader_allocation_bytes(shared_worker, length)?)
            .ok_or_else(denied)?;
    }
    Ok(GraphicsAllocationBudget {
        target,
        sampled_texture,
        shader_buffers: before_buffers - remaining,
    })
}

/// Calculate the temporary GPU allocation peak for a serial graphics draw.
/// Seed or read back each texture outside the buffer group's lifetime, and
/// keep no more than one texture transfer in flight. Buffer workers seed
/// sequentially, retain one readback buffer each, and release their uploads.
pub fn graphics_staging_bytes(
    texture_worker: &Path,
    shared_worker: &Path,
    target: [usize; 2],
    sampled_texture: Option<[usize; 2]>,
    buffer_lengths: &[usize],
) -> io::Result<u64> {
    validate_graphics_shapes(target, sampled_texture, buffer_lengths)?;
    let target_bytes =
        probe_graphics_texture(texture_worker, "--float-target-staging-size", target)?;
    let sampled_bytes = match sampled_texture {
        Some(shape) => probe_graphics_texture(texture_worker, "--sample-staging-size", shape)?,
        None => 0,
    };
    let mut buffer_readbacks = 0u64;
    let mut buffer_upload = 0;
    for &length in buffer_lengths {
        let bytes = staging_allocation_bytes(shared_worker, length)?;
        buffer_readbacks = buffer_readbacks
            .checked_add(bytes)
            .ok_or_else(invalid_reply)?;
        buffer_upload = buffer_upload.max(bytes);
    }
    let buffers = buffer_readbacks
        .checked_add(buffer_upload)
        .ok_or_else(invalid_reply)?;
    Ok(target_bytes.max(sampled_bytes).max(buffers))
}

fn validate_graphics_shapes(
    target: [usize; 2],
    sampled_texture: Option<[usize; 2]>,
    buffer_lengths: &[usize],
) -> io::Result<()> {
    let valid_shape = |shape: [usize; 2]| shape.into_iter().all(|side| (1..=256).contains(&side));
    if !valid_shape(target)
        || sampled_texture.is_some_and(|shape| !valid_shape(shape))
        || !(1..=8).contains(&buffer_lengths.len())
        || buffer_lengths
            .iter()
            .any(|length| !(4096..=1024 * 1024).contains(length))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid graphics allocation shapes",
        ));
    }
    Ok(())
}

fn probe_graphics_texture(
    texture_worker: &Path,
    command: &str,
    [width, height]: [usize; 2],
) -> io::Result<u64> {
    let reply = run_worker(
        texture_worker,
        [command, &width.to_string(), &height.to_string()],
        &[],
    )?;
    std::str::from_utf8(&reply)
        .ok()
        .and_then(|line| line.strip_suffix('\n'))
        .and_then(|bytes| bytes.parse::<u64>().ok())
        .filter(|&bytes| bytes != 0 && bytes != u64::MAX)
        .ok_or_else(invalid_reply)
}

pub struct SharedTexture {
    pub debug_layer: bool,
    pub allocation_bytes: u64,
    pub ready: u64,
}

/// Allocate a single-mip RGBA8 texture and publish it on the same adapter.
/// The client must finish GPU use, return the texture to COMMON, signal the
/// consumer fence to `ready`, and drop its imports before returning.
pub fn with_shared_rgba8(
    worker: &Path,
    names: [&str; 3],
    layout: Rgba8Layout,
    cap: u64,
    initial: &[u8],
    use_texture: impl FnOnce(&SharedTexture) -> io::Result<()> + Send,
) -> io::Result<()> {
    let mut use_texture = Some(use_texture);
    shared_texture(
        worker,
        names,
        [layout.width(), layout.height()],
        cap,
        initial,
        TextureMode::Lease,
        |event| {
            let SharedTextureEvent::Resident(texture) = event else {
                return Err(invalid_reply());
            };
            use_texture.take().ok_or_else(invalid_reply)?(texture)
        },
    )
}

pub enum SharedTextureEvent<'a> {
    Resident(&'a SharedTexture),
    Evicted,
}

/// Exercise one placement cycle for an immutable RGBA8 texture.
/// Complete both resident handoffs by returning the texture to COMMON,
/// signaling its consumer fence, and closing all imported references.
/// The evicted callback can perform unrelated work and must not use the image.
pub fn cycle_shared_rgba8(
    worker: &Path,
    names: [&str; 3],
    layout: Rgba8Layout,
    cap: u64,
    initial: &[u8],
    step: impl FnMut(SharedTextureEvent<'_>) -> io::Result<()> + Send,
) -> io::Result<()> {
    shared_texture(
        worker,
        names,
        [layout.width(), layout.height()],
        cap,
        initial,
        TextureMode::Immutable,
        step,
    )
}

/// Migrate the latest contents of a copy-writable RGBA8 texture. VUMA
/// captures completed writes before eviction and verifies them after restore.
/// The consumer completion and COMMON-state contract is unchanged.
pub fn cycle_writable_rgba8(
    worker: &Path,
    names: [&str; 3],
    layout: Rgba8Layout,
    cap: u64,
    initial: &[u8],
    step: impl FnMut(SharedTextureEvent<'_>) -> io::Result<()> + Send,
) -> io::Result<()> {
    shared_texture(
        worker,
        names,
        [layout.width(), layout.height()],
        cap,
        initial,
        TextureMode::Writable,
        step,
    )
}

/// Migrate an RGBA8 render target after the consumer's graphics work has
/// completed. VUMA snapshots the latest pixels before eviction and verifies
/// them after restoration. Return the target to COMMON before signaling.
pub fn cycle_render_target_rgba8(
    worker: &Path,
    names: [&str; 3],
    layout: Rgba8Layout,
    cap: u64,
    initial: &[u8],
    step: impl FnMut(SharedTextureEvent<'_>) -> io::Result<()> + Send,
) -> io::Result<()> {
    shared_texture(
        worker,
        names,
        [layout.width(), layout.height()],
        cap,
        initial,
        TextureMode::RenderTarget,
        step,
    )
}

/// Migrate one render target containing four tightly packed little-endian
/// 32-bit floats per pixel. The same exclusive COMMON and fence contract as
/// `cycle_render_target_rgba8` applies.
pub fn cycle_render_target_rgba32f(
    worker: &Path,
    names: [&str; 3],
    dimensions: [usize; 2],
    cap: u64,
    initial: &[u8],
    step: impl FnMut(SharedTextureEvent<'_>) -> io::Result<()> + Send,
) -> io::Result<()> {
    cycle_render_target_rgba32f_many(worker, names, dimensions, cap, initial, 1, step)
}

/// Reuse one RGBA32F render target and its shared handles for 1 to 32
/// migration cycles. The client can write at every resident handoff.
/// Return to COMMON, signal the reported value, and release imported
/// references before VUMA captures the latest pixels and evicts the target.
pub fn cycle_render_target_rgba32f_many(
    worker: &Path,
    names: [&str; 3],
    dimensions: [usize; 2],
    cap: u64,
    initial: &[u8],
    cycles: u8,
    step: impl FnMut(SharedTextureEvent<'_>) -> io::Result<()> + Send,
) -> io::Result<()> {
    if !(1..=32).contains(&cycles) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected 1 to 32 render target cycles",
        ));
    }
    shared_texture(
        worker,
        names,
        dimensions,
        cap,
        initial,
        TextureMode::FloatRenderTarget(cycles),
        step,
    )
}

#[derive(Clone, Copy)]
enum TextureMode {
    Lease,
    Immutable,
    Writable,
    RenderTarget,
    FloatRenderTarget(u8),
}

fn shared_texture(
    worker: &Path,
    names: [&str; 3],
    [width, height]: [usize; 2],
    cap: u64,
    initial: &[u8],
    mode: TextureMode,
    mut step: impl FnMut(SharedTextureEvent<'_>) -> io::Result<()> + Send,
) -> io::Result<()> {
    let [resource, producer, consumer] = names;
    validate_write_handoff(resource, producer, consumer, 1)?;
    let (pixel_bytes, cycles) = match mode {
        TextureMode::FloatRenderTarget(cycles) => (16, cycles),
        TextureMode::Lease => (4, 0),
        _ => (4, 1),
    };
    if !(1..=256).contains(&width)
        || !(1..=256).contains(&height)
        || initial.len() != width * height * pixel_bytes
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid shared texture dimensions or payload",
        ));
    }
    let width = width.to_string();
    let height = height.to_string();
    let cap_arg = cap.to_string();
    let progress = AtomicU64::new(0);
    run_worker_conversation_with_progress(
        worker,
        [
            match mode {
                TextureMode::Lease => "--allocate-shared",
                TextureMode::Immutable => "--cycle-shared",
                TextureMode::Writable => "--cycle-shared-writable",
                TextureMode::RenderTarget => "--cycle-shared-render-target",
                TextureMode::FloatRenderTarget(_) => "--cycle-shared-float-target",
            },
            &width,
            &height,
            &cap_arg,
            resource,
            producer,
            consumer,
        ],
        (cycles > 1).then_some(&progress),
        |mut input, output| {
            let mut reader = BufReader::new(output);
            input.write_all(initial)?;
            input.flush()?;
            if shared_line(&mut reader)? != b"VUMA-SHARED-TEXTURE/1\n" {
                return Err(invalid_reply());
            }
            let line = shared_line(&mut reader)?;
            if line == b"denied\n" {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "shared RGBA8 exceeds available budget",
                ));
            }
            let text = std::str::from_utf8(&line).map_err(|_| invalid_reply())?;
            let fields: Vec<_> = text.split_ascii_whitespace().collect();
            let [debug @ ("0" | "1"), bytes, "1"] = fields.as_slice() else {
                return Err(invalid_reply());
            };
            let allocation_bytes: u64 = bytes.parse().map_err(|_| invalid_reply())?;
            if allocation_bytes < initial.len() as u64 || allocation_bytes > cap {
                return Err(invalid_reply());
            }
            let mut receipt = SharedTexture {
                debug_layer: *debug == "1",
                allocation_bytes,
                ready: 1,
            };
            let mut client_result = step(SharedTextureEvent::Resident(&receipt));
            for ready in 2..=u64::from(cycles) + 1 {
                if client_result.is_err() {
                    break;
                }
                progress.fetch_add(1, Ordering::Relaxed);
                input.write_all(b"E")?;
                input.flush()?;
                if shared_line(&mut reader)? != b"evicted\n" {
                    return Err(invalid_reply());
                }
                step(SharedTextureEvent::Evicted)?;
                progress.fetch_add(1, Ordering::Relaxed);
                input.write_all(b"R")?;
                input.flush()?;
                if shared_line(&mut reader)?
                    != format!("restored {ready} {}\n", initial.len()).as_bytes()
                {
                    return Err(invalid_reply());
                }
                receipt.ready = ready;
                client_result = step(SharedTextureEvent::Resident(&receipt));
            }
            progress.fetch_add(1, Ordering::Relaxed);
            drop(input);
            let retirement = match &shared_line(&mut reader)?[..] {
                b"retired\n" if reader.fill_buf()?.is_empty() => Ok(()),
                b"consumer-incomplete\n" => Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "shared texture consumer fence incomplete",
                )),
                _ => Err(invalid_reply()),
            };
            client_result.and(retirement)
        },
    )
}

/// Verify a round trip and a subsequent rectangular update to the same texture.
pub fn execute(
    worker: &Path,
    layout: Rgba8Layout,
    rect: Rect,
    initial: &[u8],
    replacement: &[u8],
) -> io::Result<Completed> {
    let len = layout.packed_len();
    if layout.width() > 256
        || layout.height() > 256
        || initial.len() != len
        || replacement.len() != len
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid RGBA8 transfer size",
        ));
    }
    let mut expected = initial.to_vec();
    layout
        .patch_packed(&mut expected, replacement, rect)
        .map_err(io::Error::other)?;
    execute_rect(
        worker,
        [layout.width(), layout.height()],
        rect,
        layout.row_bytes(),
        [initial, replacement, &expected],
        false,
    )
}

/// Verify a round trip and a block-aligned rectangular update of a BC1 image.
pub fn execute_bc1(
    worker: &Path,
    layout: Bc1Layout,
    rect: Rect,
    initial: &[u8],
    replacement: &[u8],
) -> io::Result<Completed> {
    let len = layout.packed_len();
    if layout.width() > 256
        || layout.height() > 256
        || initial.len() != len
        || replacement.len() != len
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid BC1 transfer size",
        ));
    }
    let mut expected = initial.to_vec();
    layout
        .patch_packed(&mut expected, replacement, rect)
        .map_err(io::Error::other)?;
    execute_rect(
        worker,
        [layout.width(), layout.height()],
        rect,
        layout.row_bytes(),
        [initial, replacement, &expected],
        true,
    )
}

fn execute_rect(
    worker: &Path,
    [width, height]: [usize; 2],
    rect: Rect,
    row_bytes: usize,
    [initial, replacement, expected]: [&[u8]; 3],
    bc1: bool,
) -> io::Result<Completed> {
    let dimensions = [width, height, rect.x, rect.y, rect.width, rect.height];
    let mut args = Vec::new();
    if bc1 {
        args.push("--bc1".to_owned());
    }
    args.extend(dimensions.map(|value| value.to_string()));
    let len = initial.len();
    let payload = [initial, replacement].concat();
    let reply = run_worker_with_reply_limit(worker, args, &payload, payload.len() as u64 + 128)?;
    let mut fields = reply.splitn(3, |&byte| byte == b'\n');
    let protocol: &[u8] = if bc1 {
        b"VUMA-TEXTURE-BC1/1"
    } else {
        b"VUMA-TEXTURE/1"
    };
    if fields.next() != Some(protocol) {
        return Err(invalid_reply());
    }
    let header = std::str::from_utf8(fields.next().ok_or_else(invalid_reply)?)
        .map_err(|_| invalid_reply())?;
    let fields_text: Vec<_> = header.split_ascii_whitespace().collect();
    let [debug, pitch, "1"] = fields_text.as_slice() else {
        return Err(invalid_reply());
    };
    let debug_layer = match *debug {
        "0" => false,
        "1" => true,
        _ => return Err(invalid_reply()),
    };
    let row_pitch = pitch.parse::<usize>().map_err(|_| invalid_reply())?;
    let output = fields.next().ok_or_else(invalid_reply)?;
    if row_pitch != row_bytes.next_multiple_of(256)
        || output.len() != payload.len()
        || &output[..len] != initial
        || &output[len..] != expected
    {
        return Err(invalid_reply());
    }
    Ok(Completed {
        debug_layer,
        row_pitch,
        verified_bytes: output.len(),
        patched: output[len..].to_vec(),
    })
}

pub struct MipFootprint {
    pub row_pitch: usize,
    pub offset: usize,
}

pub struct MipCompleted {
    pub debug_layer: bool,
    pub footprints: Vec<MipFootprint>,
    pub verified_bytes: usize,
    pub packed: Vec<u8>,
}

/// Verify all subresources before and after replacing a single mip level.
/// The initial chain and replacement use tightly packed texel rows.
pub fn execute_mips(
    worker: &Path,
    layouts: &[Rgba8Layout],
    selected: usize,
    initial: &[u8],
    replacement: &[u8],
) -> io::Result<MipCompleted> {
    let shapes: Vec<_> = layouts
        .iter()
        .map(|m| [m.width(), m.height(), m.height(), m.row_bytes()])
        .collect();
    execute_mip_chain(worker, &shapes, selected, initial, replacement, false)
}

/// Verify a block-compressed chain before and after replacing one entire mip.
pub fn execute_bc1_mips(
    worker: &Path,
    layouts: &[Bc1Layout],
    selected: usize,
    initial: &[u8],
    replacement: &[u8],
) -> io::Result<MipCompleted> {
    let shapes: Vec<_> = layouts
        .iter()
        .map(|m| [m.width(), m.height(), m.block_rows(), m.row_bytes()])
        .collect();
    execute_mip_chain(worker, &shapes, selected, initial, replacement, true)
}

fn execute_mip_chain(
    worker: &Path,
    layouts: &[[usize; 4]],
    selected: usize,
    initial: &[u8],
    replacement: &[u8],
    bc1: bool,
) -> io::Result<MipCompleted> {
    let bad_size = || io::Error::new(io::ErrorKind::InvalidInput, "invalid mip layout");
    let &[width, height, _, _] = layouts.first().ok_or_else(bad_size)?;
    let &[_, _, target_rows, target_row_bytes] = layouts.get(selected).ok_or_else(bad_size)?;
    if width > 256 || height > 256 || layouts.len() > 9 || layouts.len() < 2 {
        return Err(bad_size());
    }
    let block = if bc1 { 4 } else { 1 };
    let bytes_per_block = if bc1 { 8 } else { 4 };
    let max_levels = (usize::BITS - width.max(height).leading_zeros()) as usize;
    if !width.is_multiple_of(block) || !height.is_multiple_of(block) || layouts.len() > max_levels {
        return Err(bad_size());
    }
    for (level, shape) in layouts.iter().enumerate() {
        let w = (width >> level).max(1);
        let h = (height >> level).max(1);
        if *shape != [w, h, h.div_ceil(block), w.div_ceil(block) * bytes_per_block] {
            return Err(bad_size());
        }
    }
    let packed_len = |[_, _, rows, row_bytes]: &[usize; 4]| rows * row_bytes;
    let len = layouts.iter().map(packed_len).sum::<usize>();
    if initial.len() != len || replacement.len() != target_rows * target_row_bytes {
        return Err(bad_size());
    }
    let offset = layouts[..selected].iter().map(packed_len).sum::<usize>();
    let mut expected = initial.to_vec();
    expected[offset..offset + replacement.len()].copy_from_slice(replacement);
    let args = [
        if bc1 { "--bc1-mips" } else { "--mips" }.to_owned(),
        width.to_string(),
        height.to_string(),
        layouts.len().to_string(),
        selected.to_string(),
    ];
    let input = [initial, replacement].concat();
    let reply = run_worker_with_reply_limit(worker, args, &input, (2 * len + 512) as u64)?;
    let mut fields = reply.splitn(3 + layouts.len(), |&byte| byte == b'\n');
    let protocol: &[u8] = if bc1 {
        b"VUMA-TEXTURE-BC1-MIPS/1"
    } else {
        b"VUMA-TEXTURE-MIPS/1"
    };
    if fields.next() != Some(protocol) {
        return Err(invalid_reply());
    }
    let header = fields.next().ok_or_else(invalid_reply)?;
    let trailer = format!(" {} {selected} 1", layouts.len());
    let debug_layer = match header.strip_suffix(trailer.as_bytes()) {
        Some(b"0") => false,
        Some(b"1") => true,
        _ => return Err(invalid_reply()),
    };
    let mut footprints = Vec::with_capacity(layouts.len());
    let mut prior_end = 0;
    for &[expected_width, expected_height, rows, row_bytes] in layouts {
        let line = std::str::from_utf8(fields.next().ok_or_else(invalid_reply)?)
            .map_err(|_| invalid_reply())?;
        let values = line
            .split_ascii_whitespace()
            .map(str::parse::<usize>)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| invalid_reply())?;
        let &[width, height, row_pitch, offset] = values.as_slice() else {
            return Err(invalid_reply());
        };
        if width != expected_width
            || height != expected_height
            || row_pitch != row_bytes.next_multiple_of(256)
            || !offset.is_multiple_of(512)
            || offset < prior_end
            || (footprints.is_empty() && offset != 0)
        {
            return Err(invalid_reply());
        }
        prior_end = offset
            .checked_add((rows - 1) * row_pitch + row_bytes)
            .ok_or_else(invalid_reply)?;
        footprints.push(MipFootprint { row_pitch, offset });
    }
    let bytes = fields.next().ok_or_else(invalid_reply)?;
    if bytes.len() != 2 * len || &bytes[..len] != initial || bytes[len..] != expected {
        return Err(invalid_reply());
    }
    Ok(MipCompleted {
        debug_layer,
        footprints,
        verified_bytes: bytes.len(),
        packed: bytes[len..].to_vec(),
    })
}

#[cfg(test)]
mod shared_texture_tests {
    use super::*;

    #[test]
    #[ignore = "requires D3D12 hardware and the native texture worker"]
    fn float_target_keeps_successive_frames_across_migrations() {
        let worker = std::env::var_os("VUMA_TEXTURE_WORKER").unwrap();
        let worker = Path::new(&worker);
        let id = std::process::id();
        let names =
            ["image", "ready", "done"].map(|role| format!("Local\\VUMA-frames-{id}-{role}"));
        let names = names.each_ref().map(String::as_str);
        let [resource, producer, consumer] = names;
        let shape = [37, 19];
        let cap = probe_graphics_texture(worker, "--float-target-allocation-size", shape).unwrap();
        let initial = 0.125_f32.to_le_bytes().repeat(shape[0] * shape[1] * 4);
        let mut expected = initial.clone();
        let mut events = Vec::new();
        cycle_render_target_rgba32f_many(worker, names, shape, cap, &initial, 3, |event| {
            let SharedTextureEvent::Resident(receipt) = event else {
                events.push(0);
                return Ok(());
            };
            assert_eq!(receipt.allocation_bytes, cap);
            let ready = receipt.ready.to_string();
            let reply = if receipt.ready < 4 {
                let x = receipt.ready as usize * 7;
                let start = (shape[0] + x) * 16;
                let color = [1.0_f32, 0.0, 1.0, 1.0].map(f32::to_le_bytes).concat();
                expected[start..start + 16].copy_from_slice(&color);
                let x = x.to_string();
                let args = [
                    "--clear-shared",
                    resource,
                    producer,
                    consumer,
                    &ready,
                    &x,
                    "1",
                    "1",
                    "1",
                ];
                run_worker_with_reply_limit(worker, args, &[], expected.len() as u64 + 64)?
            } else {
                let args = ["--consume-shared", resource, producer, consumer, &ready];
                run_worker_with_reply_limit(worker, args, &[], expected.len() as u64 + 64)?
            };
            let header = format!(
                "VUMA-TEXTURE-CONSUMER/1\n{}\n",
                u8::from(receipt.debug_layer)
            );
            assert_eq!(
                reply.strip_prefix(header.as_bytes()),
                Some(expected.as_slice())
            );
            events.push(receipt.ready);
            Ok(())
        })
        .unwrap();
        assert_eq!(events, [1, 0, 2, 0, 3, 0, 4]);
        let unsignaled =
            cycle_render_target_rgba32f_many(worker, names, shape, cap, &initial, 2, |event| {
                if matches!(event, SharedTextureEvent::Resident(receipt) if receipt.ready == 1) {
                    let args = ["--consume-shared", resource, producer, consumer, "1"];
                    run_worker_with_reply_limit(worker, args, &[], initial.len() as u64 + 64)?;
                }
                Ok(())
            });
        assert!(unsignaled
            .unwrap_err()
            .to_string()
            .contains("completed consumer fence"));
        println!(
            "shared RGBA32F sequence | verified_bytes={} | migrations=3 | stale_fence=rejected",
            initial.len()
        );
    }

    #[test]
    #[ignore = "requires D3D12 hardware and the native graphics client"]
    fn two_drawn_targets_hold_budget_until_retirement() {
        use std::{ffi::OsStr, sync::mpsc, thread, time::Duration};

        let worker = std::env::var_os("VUMA_TEXTURE_WORKER").unwrap();
        let worker = Path::new(&worker);
        let client = std::env::var_os("VUMA_TEXTURE_DRAW_CLIENT").unwrap();
        let vertex = std::env::var_os("VUMA_TEXTURE_DRAW_VS").unwrap();
        let pixel = std::env::var_os("VUMA_TEXTURE_DRAW_PS").unwrap();
        let (client, vertex, pixel) = (Path::new(&client), vertex.as_os_str(), pixel.as_os_str());
        let shape = [37, 19];
        let target =
            probe_graphics_texture(worker, "--float-target-allocation-size", shape).unwrap();
        let staging = probe_graphics_texture(worker, "--float-target-staging-size", shape).unwrap();
        let plan = GraphicsAllocationBudget {
            target,
            sampled_texture: 0,
            shader_buffers: 0,
        };
        let pool = GraphicsBudgetPool::new(2 * target, 2 * staging);
        let timeout = Duration::from_secs(15);
        let id = std::process::id();
        let draw = |slot, seed: f32, drawn: mpsc::Sender<()>, retire: mpsc::Receiver<()>| {
            let names = ["image", "ready", "done"]
                .map(|role| format!("Local\\VUMA-overlap-{id}-{slot}-{role}"));
            let names = names.each_ref().map(String::as_str);
            let initial = seed.to_le_bytes().repeat(shape[0] * shape[1] * 4);
            let mut expected = initial.clone();
            for y in 3..8 {
                for x in 7..18 {
                    let color: [f32; 4] = if (x + y) % 2 == 0 {
                        [1.0, 0.0, 0.0, 1.0]
                    } else {
                        [0.0, 1.0, 1.0, 1.0]
                    };
                    let start = (y * shape[0] + x) * 16;
                    let (lanes, _) = expected[start..start + 16].as_chunks_mut::<4>();
                    for (lane, value) in lanes.iter_mut().zip(color) {
                        *lane = value.to_le_bytes();
                    }
                }
            }
            let reservation = pool.reserve(&plan, staging)?;
            cycle_render_target_rgba32f(worker, names, shape, target, &initial, move |event| {
                let SharedTextureEvent::Resident(receipt) = event else {
                    return Ok(());
                };
                assert_eq!(receipt.allocation_bytes, target);
                let debug = u8::from(receipt.debug_layer);
                if receipt.ready == 1 {
                    let args = names.map(OsStr::new).into_iter().chain([vertex, pixel]);
                    let reply = run_worker_with_reply_limit(client, args, &[], 64)?;
                    assert_eq!(reply, format!("draw=1 debug={debug}").as_bytes());
                    drawn.send(()).map_err(io::Error::other)?;
                    retire.recv_timeout(timeout).map_err(io::Error::other)?;
                } else {
                    let [resource, producer, consumer] = names;
                    let args = ["--consume-shared", resource, producer, consumer, "2"];
                    let reply =
                        run_worker_with_reply_limit(worker, args, &[], expected.len() as u64 + 64)?;
                    let header = format!("VUMA-TEXTURE-CONSUMER/1\n{debug}\n");
                    assert_eq!(
                        reply.strip_prefix(header.as_bytes()),
                        Some(expected.as_slice())
                    );
                }
                Ok(())
            })?;
            reservation.release();
            io::Result::Ok(())
        };
        thread::scope(|scope| {
            let (drawn, ready) = mpsc::channel();
            let (release_a, retire_a) = mpsc::channel();
            let (release_b, retire_b) = mpsc::channel();
            let first = drawn.clone();
            let a = scope.spawn(|| draw(0, 0.125, first, retire_a));
            let b = scope.spawn(|| draw(1, 0.25, drawn, retire_b));
            ready.recv_timeout(timeout).unwrap();
            ready.recv_timeout(timeout).unwrap();
            assert!(
                matches!(pool.reserve(&plan, staging), Err(e) if e.kind() == io::ErrorKind::WouldBlock)
            );
            release_a.send(()).unwrap();
            a.join().unwrap().unwrap();
            pool.reserve(&plan, staging).unwrap().release();
            release_b.send(()).unwrap();
            b.join().unwrap().unwrap();
        });
        println!("shared RGBA32F draws | concurrent_targets=2 | third_denied=true | retirement_reclaimed=true");
    }

    #[test]
    #[ignore = "requires D3D12 hardware and the native texture worker"]
    fn shared_rgba8_texture_survives_independent_import_until_retirement() {
        let worker = std::env::var_os("VUMA_TEXTURE_WORKER").unwrap();
        let worker = Path::new(&worker);
        let id = std::process::id();
        let names =
            ["image", "ready", "done"].map(|role| format!("Local\\VUMA-texture-{id}-{role}"));
        let names = names.each_ref().map(String::as_str);
        let layout = Rgba8Layout::new(37, 19, 160).unwrap();
        let image: Vec<_> = (0..layout.packed_len())
            .map(|i| ((i * 13 + 19) % 251) as u8)
            .collect();
        let missing = with_shared_rgba8(worker, names, layout, 65536, &image, |_| Ok(()));
        assert_eq!(missing.unwrap_err().kind(), io::ErrorKind::TimedOut);
        let denied = with_shared_rgba8(worker, names, layout, 0, &image, |_| {
            panic!("denied texture published")
        });
        assert_eq!(denied.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        let [resource, producer, consumer] = names;
        let command = ["--consume-shared", resource, producer, consumer];
        with_shared_rgba8(worker, names, layout, 65536, &image, |receipt| {
            assert_eq!(receipt.ready, 1);
            let require_debug = std::env::var_os("VUMA_REQUIRE_DEBUG_LAYER").is_some();
            let response =
                run_worker_with_reply_limit(worker, command, &[], image.len() as u64 + 64)?;
            let header = if require_debug || receipt.debug_layer {
                b"VUMA-TEXTURE-CONSUMER/1\n1\n".as_slice()
            } else {
                b"VUMA-TEXTURE-CONSUMER/1\n0\n".as_slice()
            };
            assert_eq!(response.strip_prefix(header), Some(image.as_slice()));
            Ok(())
        })
        .unwrap();
        let retired = run_worker_with_reply_limit(worker, command, &[], image.len() as u64 + 64);
        assert!(retired.is_err());
        let mut order = Vec::new();
        cycle_shared_rgba8(worker, names, layout, 65536, &image, |event| {
            match event {
                SharedTextureEvent::Resident(receipt) => {
                    let ready = receipt.ready.to_string();
                    let command = ["--consume-shared", resource, producer, consumer, &ready];
                    let reply =
                        run_worker_with_reply_limit(worker, command, &[], image.len() as u64 + 64)?;
                    let header = if receipt.debug_layer {
                        b"VUMA-TEXTURE-CONSUMER/1\n1\n".as_slice()
                    } else {
                        b"VUMA-TEXTURE-CONSUMER/1\n0\n".as_slice()
                    };
                    assert_eq!(reply.strip_prefix(header), Some(image.as_slice()));
                    order.push(receipt.ready);
                }
                SharedTextureEvent::Evicted => order.push(0),
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(order, [1, 0, 2]);
        let unsignaled = cycle_shared_rgba8(worker, names, layout, 65536, &image, |event| {
            assert!(matches!(event, SharedTextureEvent::Resident(_)));
            Ok(())
        });
        assert!(unsignaled
            .unwrap_err()
            .to_string()
            .contains("completed consumer fence"));
        println!(
            "shared RGBA8 cycle | restored_bytes={} | unsignaled_eviction=rejected",
            image.len()
        );
        let replacement: Vec<_> = image.iter().map(|&byte| byte ^ 0xa5).collect();
        let rect = Rect {
            x: 7,
            y: 3,
            width: 11,
            height: 5,
        };
        let mut expected = image.clone();
        layout
            .patch_packed(&mut expected, &replacement, rect)
            .unwrap();
        let mut restored = false;
        cycle_writable_rgba8(worker, names, layout, 65536, &image, |event| {
            let SharedTextureEvent::Resident(receipt) = event else {
                return Ok(());
            };
            let (reply, after_restore) = if receipt.ready == 1 {
                let args = [
                    "--patch-shared",
                    resource,
                    producer,
                    consumer,
                    "1",
                    "7",
                    "3",
                    "11",
                    "5",
                ];
                (
                    run_worker_with_reply_limit(
                        worker,
                        args,
                        &replacement,
                        image.len() as u64 + 64,
                    )?,
                    false,
                )
            } else {
                let args = ["--consume-shared", resource, producer, consumer, "2"];
                (
                    run_worker_with_reply_limit(worker, args, &[], image.len() as u64 + 64)?,
                    true,
                )
            };
            let debug_header = if receipt.debug_layer {
                b"VUMA-TEXTURE-CONSUMER/1\n1\n".as_slice()
            } else {
                b"VUMA-TEXTURE-CONSUMER/1\n0\n".as_slice()
            };
            assert_eq!(reply.strip_prefix(debug_header), Some(expected.as_slice()));
            restored |= after_restore;
            Ok(())
        })
        .unwrap();
        assert!(restored);
        println!(
            "writable shared RGBA8 cycle | restored_bytes={} | updated_pixels=55",
            image.len()
        );
        let clear: Vec<_> = [255, 0, 255, 255]
            .into_iter()
            .cycle()
            .take(image.len())
            .collect();
        let mut expected = image.clone();
        layout.patch_packed(&mut expected, &clear, rect).unwrap();
        let mut handoffs = 0;
        cycle_render_target_rgba8(worker, names, layout, 65536, &image, |event| {
            let SharedTextureEvent::Resident(receipt) = event else {
                return Ok(());
            };
            let reply = if receipt.ready == 1 {
                let args = [
                    "--clear-shared",
                    resource,
                    producer,
                    consumer,
                    "1",
                    "7",
                    "3",
                    "11",
                    "5",
                ];
                run_worker_with_reply_limit(worker, args, &[], image.len() as u64 + 64)?
            } else {
                let args = ["--consume-shared", resource, producer, consumer, "2"];
                run_worker_with_reply_limit(worker, args, &[], image.len() as u64 + 64)?
            };
            let header = if receipt.debug_layer {
                b"VUMA-TEXTURE-CONSUMER/1\n1\n".as_slice()
            } else {
                b"VUMA-TEXTURE-CONSUMER/1\n0\n".as_slice()
            };
            assert_eq!(reply.strip_prefix(header), Some(expected.as_slice()));
            handoffs += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(handoffs, 2);
        println!(
            "shared RGBA8 render target | restored_bytes={} | cleared_pixels=55",
            image.len()
        );
        let client = std::env::var_os("VUMA_TEXTURE_DRAW_CLIENT").unwrap();
        let vertex = std::env::var_os("VUMA_TEXTURE_DRAW_VS").unwrap();
        let pixel = std::env::var_os("VUMA_TEXTURE_DRAW_PS").unwrap();
        let mut expected = image.clone();
        for y in rect.y..rect.y + rect.height {
            for x in rect.x..rect.x + rect.width {
                let rgba = if (x + y) % 2 == 0 {
                    [255, 0, 0, 255]
                } else {
                    [0, 255, 255, 255]
                };
                let start = (y * layout.width() + x) * 4;
                expected[start..start + 4].copy_from_slice(&rgba);
            }
        }
        let mut verified_draw = false;
        cycle_render_target_rgba8(worker, names, layout, 65536, &image, |event| {
            let SharedTextureEvent::Resident(receipt) = event else {
                return Ok(());
            };
            if receipt.ready == 1 {
                let args = [resource, producer, consumer].map(std::ffi::OsStr::new);
                let args = args
                    .into_iter()
                    .chain([vertex.as_os_str(), pixel.as_os_str()]);
                let result = run_worker_with_reply_limit(Path::new(&client), args, &[], 64)?;
                let expected = if receipt.debug_layer {
                    b"draw=1 debug=1"
                } else {
                    b"draw=1 debug=0"
                };
                assert_eq!(result, expected);
            } else {
                let args = ["--inspect-shared", resource, producer, consumer, "2"];
                let reply =
                    run_worker_with_reply_limit(worker, args, &[], image.len() as u64 + 64)?;
                let header = if receipt.debug_layer {
                    b"VUMA-TEXTURE-CONSUMER/1\n1\n".as_slice()
                } else {
                    b"VUMA-TEXTURE-CONSUMER/1\n0\n".as_slice()
                };
                assert_eq!(reply.strip_prefix(header), Some(expected.as_slice()));
                let verify_present = std::env::var_os("VUMA_TEXTURE_VERIFY_PRESENT").is_some();
                let command = if verify_present {
                    "--present"
                } else {
                    "--copy-frame"
                };
                let args = [command, resource, producer, consumer];
                let copied = run_worker_with_reply_limit(
                    Path::new(&client),
                    args,
                    &[],
                    image.len() as u64 + 64,
                )?;
                let header = format!(
                    "swap_chain_copy=1 present={} debug={}\n",
                    u8::from(verify_present),
                    u8::from(receipt.debug_layer)
                );
                assert_eq!(
                    copied.strip_prefix(header.as_bytes()),
                    Some(expected.as_slice())
                );
                verified_draw = true;
            }
            Ok(())
        })
        .unwrap();
        assert!(verified_draw);
        println!(
            "shared RGBA8 shader draw | restored_bytes={} | drawn_pixels=55 | swap_chain_copy=verified",
            image.len()
        );
        println!("owned shared RGBA8 texture | verified_bytes={} | budget_denied=verified | retirement=verified", image.len());
    }
}
