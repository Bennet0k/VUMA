// SPDX-License-Identifier: MPL-2.0

use crate::{invalid_reply, run_worker_with_reply_limit};
use std::{io, path::Path};
use vuma_core::texture::{Bc1Layout, Rect, Rgba8Layout};

pub struct Completed {
    pub debug_layer: bool,
    pub row_pitch: usize,
    pub verified_bytes: usize,
    pub patched: Vec<u8>,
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
