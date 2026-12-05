// SPDX-License-Identifier: MPL-2.0

use super::{
    copy_path, status, D3D12, D3D12_REQUIRE_DEBUG, HARDWARE_ERROR, INVALID_ARGUMENT,
    MAX_PATH_BYTES, VERIFY_ERROR,
};
use std::{io, panic::catch_unwind, path::Path};
use vuma_core::workload::PAYLOAD_BYTES;
use vuma_d3d12::shared::{
    read_shared_range, run_live_shader_groups, run_live_shader_residency,
    with_fenced_shared_buffer, SharedBufferRequest,
};

use std::collections::BTreeMap;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
pub use vuma_d3d12::shared::ArenaBuffer;
use vuma_d3d12::shared::{
    PersistentPlacedHeap, PersistentSharedBuffer, PlacedBufferArena, SharedAllocationPool,
};

static NEXT_POOL: AtomicU64 = AtomicU64::new(1);
static SHARED_POOLS: Mutex<BTreeMap<u64, Arc<SharedAllocationPool>>> = Mutex::new(BTreeMap::new());
static NEXT_BUFFER: AtomicU64 = AtomicU64::new(1);
static NEXT_HEAP: AtomicU64 = AtomicU64::new(1);
enum NativeHeap {
    Fixed(PersistentPlacedHeap),
    Arena(Arc<Mutex<PlacedBufferArena>>),
}

static PERSISTENT_HEAPS: Mutex<BTreeMap<u64, NativeHeap>> = Mutex::new(BTreeMap::new());
static PERSISTENT_BUFFERS: Mutex<BTreeMap<u64, Arc<Mutex<PersistentSharedBuffer>>>> =
    Mutex::new(BTreeMap::new());

/// Open a process-local shared allocation budget.
///
/// # Safety
///
/// The output pointer is aligned, writable, and exclusive for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_pool_open(cap: u64, output: *mut u64) -> u32 {
    if output.is_null() || !output.is_aligned() {
        return INVALID_ARGUMENT;
    }
    status(catch_unwind(|| {
        let id = NEXT_POOL
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| super::MEMORY_ERROR)?;
        SHARED_POOLS
            .lock()
            .map_err(|_| super::PANIC)?
            .insert(id, Arc::new(SharedAllocationPool::new(cap)));
        // SAFETY: the caller provides aligned, exclusive writable storage.
        unsafe { output.write(id) };
        Ok(())
    }))
}

/// Query the bytes reserved in a process-local shared allocation budget.
///
/// # Safety
///
/// The output pointer is aligned, writable, and exclusive for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_pool_used(handle: u64, output: *mut u64) -> u32 {
    if output.is_null() || !output.is_aligned() {
        return INVALID_ARGUMENT;
    }
    status(catch_unwind(|| {
        let pools = SHARED_POOLS.lock().map_err(|_| super::PANIC)?;
        let pool = pools.get(&handle).ok_or(INVALID_ARGUMENT)?;
        // SAFETY: the caller provides aligned, exclusive writable storage.
        unsafe { output.write(pool.used_bytes()) };
        Ok(())
    }))
}

#[repr(C)]
pub struct SharedPoolBudgetReceipt {
    pub cap: u64,
    pub used: u64,
    pub available: u64,
}

/// Read cap, charges and available bytes from one pool state.
///
/// # Safety
/// The output pointer is aligned, writable, and exclusive for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_pool_budget(
    handle: u64,
    output: *mut SharedPoolBudgetReceipt,
) -> u32 {
    if output.is_null() || !output.is_aligned() {
        return INVALID_ARGUMENT;
    }
    status(catch_unwind(|| {
        let pools = SHARED_POOLS.lock().map_err(|_| super::PANIC)?;
        let budget = pools
            .get(&handle)
            .ok_or(INVALID_ARGUMENT)?
            .budget_snapshot();
        // SAFETY: the caller provides aligned, exclusive writable storage.
        unsafe {
            output.write(SharedPoolBudgetReceipt {
                cap: budget.cap,
                used: budget.used,
                available: budget.available,
            });
        }
        Ok(())
    }))
}

/// Change the cap for future reservations without releasing existing charges.
#[unsafe(no_mangle)]
pub extern "C" fn vuma_adapter_shared_pool_set_cap(handle: u64, cap: u64) -> u32 {
    status(catch_unwind(|| {
        let pools = SHARED_POOLS.lock().map_err(|_| super::PANIC)?;
        let pool = pools.get(&handle).ok_or(INVALID_ARGUMENT)?;
        pool.set_cap(cap);
        Ok(())
    }))
}

/// Close an unused budget; outstanding or unconfirmed charges keep it open.
#[unsafe(no_mangle)]
pub extern "C" fn vuma_adapter_shared_pool_close(handle: u64) -> u32 {
    status(catch_unwind(|| {
        let mut pools = SHARED_POOLS.lock().map_err(|_| super::PANIC)?;
        let pool = pools.get(&handle).ok_or(INVALID_ARGUMENT)?;
        if Arc::strong_count(pool) != 1 || pool.used_bytes() != 0 {
            return Err(BUSY);
        }
        pools.remove(&handle);
        Ok(())
    }))
}

#[cfg(test)]
mod persistent_pool_tests {
    use super::*;

    #[test]
    fn pool_handles_reject_stale_ids_and_keep_outputs_on_error() {
        let mut handle = 0;
        // SAFETY: both output pointers refer to live, aligned local values.
        assert_eq!(
            unsafe { vuma_adapter_shared_pool_open(65536, &mut handle) },
            0
        );
        let mut used = 42;
        assert_eq!(
            unsafe { vuma_adapter_shared_pool_used(handle, &mut used) },
            0
        );
        assert_eq!(used, 0);
        let held = SHARED_POOLS.lock().unwrap().get(&handle).unwrap().clone();
        assert_eq!(vuma_adapter_shared_pool_close(handle), 6);
        drop(held);
        assert_eq!(vuma_adapter_shared_pool_close(handle), 0);
        used = 42;
        assert_eq!(
            unsafe { vuma_adapter_shared_pool_used(handle, &mut used) },
            INVALID_ARGUMENT
        );
        assert_eq!(used, 42);
        assert_eq!(vuma_adapter_shared_pool_close(handle), INVALID_ARGUMENT);
    }
}

const BUSY: u32 = 6;
const BUDGET_DENIED: u32 = 7;
const CALLBACK_ERROR: u32 = 8;
const UNSUPPORTED: u32 = 9;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SharedName {
    pub bytes: *const u8,
    pub length: usize,
}

#[repr(C)]
pub struct SharedRequest {
    pub worker: SharedName,
    pub resource: SharedName,
    pub producer: SharedName,
    pub consumer: SharedName,
    pub initial: *const u8,
    pub initial_length: usize,
    pub local_cap: u64,
}

/// Open a persistent shared shader buffer under an existing pool.
///
/// # Safety
///
/// The request and its input ranges must be readable for this call. Both
/// output pointers must be aligned, writable, and mutually disjoint.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_buffer_open(
    pool_handle: u64,
    request: *const SharedRequest,
    handle: *mut u64,
    ready: *mut u64,
) -> u32 {
    if request.is_null()
        || !request.is_aligned()
        || handle.is_null()
        || !handle.is_aligned()
        || ready.is_null()
        || !ready.is_aligned()
        || handle == ready
    {
        return INVALID_ARGUMENT;
    }
    status(catch_unwind(|| {
        let pool = SHARED_POOLS
            .lock()
            .map_err(|_| super::PANIC)?
            .get(&pool_handle)
            .cloned()
            .ok_or(INVALID_ARGUMENT)?;
        // SAFETY: caller provides a live, aligned request.
        let request = unsafe { &*request };
        if request.initial.is_null()
            || !(PAYLOAD_BYTES..=1024 * 1024).contains(&request.initial_length)
        {
            return Err(INVALID_ARGUMENT);
        }
        let mut names = Vec::new();
        for value in [
            request.worker,
            request.resource,
            request.producer,
            request.consumer,
        ] {
            if value.bytes.is_null() || !(1..=MAX_PATH_BYTES).contains(&value.length) {
                return Err(INVALID_ARGUMENT);
            }
            // SAFETY: the caller keeps each name range readable.
            names.push(unsafe { copy_path(value.bytes, value.length) }?);
        }
        // SAFETY: the caller provides initialized input for the validated length.
        let initial =
            unsafe { std::slice::from_raw_parts(request.initial, request.initial_length) };
        let id = NEXT_BUFFER
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| super::MEMORY_ERROR)?;
        let buffer = PersistentSharedBuffer::open(
            pool,
            Path::new(&names[0]),
            [&names[1], &names[2], &names[3]],
            request.local_cap,
            initial,
        )
        .map_err(persistent_error)?;
        let value = buffer.ready();
        PERSISTENT_BUFFERS
            .lock()
            .map_err(|_| super::PANIC)?
            .insert(id, Arc::new(Mutex::new(buffer)));
        // SAFETY: outputs are distinct and writable as required by the contract.
        unsafe {
            handle.write(id);
            ready.write(value);
        }
        Ok(())
    }))
}

fn persistent_error(error: io::Error) -> u32 {
    match error.kind() {
        io::ErrorKind::InvalidInput => INVALID_ARGUMENT,
        io::ErrorKind::WouldBlock => BUDGET_DENIED,
        io::ErrorKind::InvalidData => VERIFY_ERROR,
        _ => HARDWARE_ERROR,
    }
}

fn mixed_heap_error(error: io::Error) -> u32 {
    match error.kind() {
        io::ErrorKind::Unsupported => UNSUPPORTED,
        _ => persistent_error(error),
    }
}

/// Advance a persistent buffer after the previous consumer fence completed.
///
/// # Safety
///
/// The output pointer is aligned, writable and exclusive for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_buffer_reuse(handle: u64, ready: *mut u64) -> u32 {
    if ready.is_null() || !ready.is_aligned() {
        return INVALID_ARGUMENT;
    }
    status(catch_unwind(|| {
        let buffer = PERSISTENT_BUFFERS
            .lock()
            .map_err(|_| super::PANIC)?
            .get(&handle)
            .cloned()
            .ok_or(INVALID_ARGUMENT)?;
        let mut buffer = buffer.try_lock().map_err(|error| match error {
            std::sync::TryLockError::WouldBlock => 6,
            std::sync::TryLockError::Poisoned(_) => super::PANIC,
        })?;
        let value = buffer.reuse().map_err(persistent_error)?;
        // SAFETY: the caller supplies exclusive writable output storage.
        unsafe { ready.write(value) };
        Ok(())
    }))
}

/// Retire a persistent buffer. A busy handle remains valid for a retry.
/// Once retirement begins, the handle is invalid even if retirement fails.
#[unsafe(no_mangle)]
pub extern "C" fn vuma_adapter_shared_buffer_close(handle: u64) -> u32 {
    status(catch_unwind(|| {
        let entry = {
            let mut buffers = PERSISTENT_BUFFERS.lock().map_err(|_| super::PANIC)?;
            let entry = buffers.get(&handle).ok_or(INVALID_ARGUMENT)?;
            if Arc::strong_count(entry) != 1 {
                return Err(BUSY);
            }
            buffers.remove(&handle).ok_or(INVALID_ARGUMENT)?
        };
        Arc::try_unwrap(entry)
            .map_err(|_| super::PANIC)?
            .into_inner()
            .map_err(|_| super::PANIC)?
            .retire()
            .map_err(persistent_error)
    }))
}

#[repr(C)]
pub struct SharedRenderTargetRequest {
    pub worker: SharedName,
    pub resource: SharedName,
    pub producer: SharedName,
    pub consumer: SharedName,
    pub width: u32,
    pub height: u32,
    pub initial: *const u8,
    pub initial_length: usize,
    pub local_cap: u64,
}

pub type SharedRenderStep = unsafe extern "C" fn(context: usize, ready: u64) -> u32;

/// Share and migrate one RGBA8 render target. A zero ready value reports an
/// evicted resource, while values 1 and 2 grant exclusive resident access.
///
/// # Safety
///
/// The request and its pointed-to inputs remain aligned where required, live,
/// readable, and immutable for the call. The callback and context must be valid
/// on the worker exchange thread and must not unwind. After each resident
/// event the client finishes GPU work, returns the target to COMMON, signals
/// the consumer fence, and releases all imports. Do not access an evicted target.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_render_target_cycle(
    mode: u32,
    request: *const SharedRenderTargetRequest,
    step: Option<SharedRenderStep>,
    context: usize,
) -> u32 {
    // SAFETY: this wrapper forwards the same caller contract unchanged.
    unsafe { render_target_cycle(mode, request, step, context, None) }
}

/// The RGBA32F form of the native render-target cycle. Initial data
/// contains four tightly packed little-endian floats per pixel.
///
/// # Safety
///
/// All pointer, callback, and GPU handoff requirements of
/// `vuma_adapter_shared_render_target_cycle` apply.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_render_target_rgba32f_cycle(
    mode: u32,
    request: *const SharedRenderTargetRequest,
    step: Option<SharedRenderStep>,
    context: usize,
) -> u32 {
    // SAFETY: this wrapper forwards the same caller contract unchanged.
    unsafe { render_target_cycle(mode, request, step, context, Some(1)) }
}

/// Run 1 to 32 RGBA32F migrations under one native render-target lease.
///
/// # Safety
///
/// All pointer, callback, and GPU handoff requirements of
/// `vuma_adapter_shared_render_target_cycle` apply. Complete each resident
/// handoff using the current callback value, including the final one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_render_target_rgba32f_cycles(
    mode: u32,
    request: *const SharedRenderTargetRequest,
    cycles: u32,
    step: Option<SharedRenderStep>,
    context: usize,
) -> u32 {
    let cycles = match cycles {
        1..=32 => cycles as u8,
        _ => return INVALID_ARGUMENT,
    };
    // SAFETY: this wrapper forwards the same caller contract unchanged.
    unsafe { render_target_cycle(mode, request, step, context, Some(cycles)) }
}

/// # Safety
/// The caller satisfies the native render target input and callback contract.
unsafe fn render_target_cycle(
    mode: u32,
    request: *const SharedRenderTargetRequest,
    step: Option<SharedRenderStep>,
    context: usize,
    float_cycles: Option<u8>,
) -> u32 {
    use vuma_core::texture::Rgba8Layout;
    use vuma_d3d12::texture::{
        cycle_render_target_rgba32f_many, cycle_render_target_rgba8, SharedTextureEvent,
    };

    let Some(step) = step else {
        return INVALID_ARGUMENT;
    };
    if request.is_null() || !request.is_aligned() || !matches!(mode, D3D12 | D3D12_REQUIRE_DEBUG) {
        return INVALID_ARGUMENT;
    }
    status(catch_unwind(|| {
        // SAFETY: the C contract guarantees a live initialized request with checked alignment.
        let request = unsafe { &*request };
        if !(1..=256).contains(&request.width) || !(1..=256).contains(&request.height) {
            return Err(INVALID_ARGUMENT);
        }
        let dimensions = [request.width as usize, request.height as usize];
        let pixel_bytes = if float_cycles.is_some() { 16 } else { 4 };
        if request.initial.is_null()
            || request.initial_length != dimensions[0] * dimensions[1] * pixel_bytes
        {
            return Err(INVALID_ARGUMENT);
        }
        let name = |value: SharedName| {
            if value.bytes.is_null() || !(1..=MAX_PATH_BYTES).contains(&value.length) {
                return Err(INVALID_ARGUMENT);
            }
            // SAFETY: the C contract guarantees the bounded input range stays readable.
            unsafe { copy_path(value.bytes, value.length) }
        };
        let worker = name(request.worker)?;
        let names = [
            name(request.resource)?,
            name(request.producer)?,
            name(request.consumer)?,
        ];
        // SAFETY: the caller keeps the initial bytes immutable and readable,
        // with length bounded by the validated texture dimensions.
        let initial =
            unsafe { std::slice::from_raw_parts(request.initial, request.initial_length) };
        let dispatch = |event: SharedTextureEvent<'_>| {
            let ready = match event {
                SharedTextureEvent::Resident(info) => {
                    if mode == D3D12_REQUIRE_DEBUG && !info.debug_layer {
                        return Err(io::Error::other("D3D12 debug layer required"));
                    }
                    info.ready
                }
                SharedTextureEvent::Evicted => 0,
            };
            // SAFETY: the contract keeps the callback and its context
            // valid on the exchange thread for the scoped call.
            if unsafe { step(context, ready) } == 0 {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "native client rejected render target handoff",
                ))
            }
        };
        let names = names.each_ref().map(String::as_str);
        let worker = Path::new(&worker);
        let result = if let Some(cycles) = float_cycles {
            cycle_render_target_rgba32f_many(
                worker,
                names,
                dimensions,
                request.local_cap,
                initial,
                cycles,
                dispatch,
            )
        } else {
            let layout = Rgba8Layout::new(dimensions[0], dimensions[1], dimensions[0] * 4)
                .map_err(|_| INVALID_ARGUMENT)?;
            cycle_render_target_rgba8(worker, names, layout, request.local_cap, initial, dispatch)
        };
        result.map_err(|error| match error.kind() {
            io::ErrorKind::InvalidInput => INVALID_ARGUMENT,
            io::ErrorKind::InvalidData => VERIFY_ERROR,
            io::ErrorKind::WouldBlock => BUDGET_DENIED,
            io::ErrorKind::Interrupted => CALLBACK_ERROR,
            _ => HARDWARE_ERROR,
        })
    }))
}

pub type SharedConsumer =
    unsafe extern "C" fn(context: usize, ready: u64, allocation_bytes: u64) -> u32;

#[repr(C)]
pub struct PlacedBuffer {
    pub offset: u64,
    pub width: u64,
}

#[repr(C)]
pub struct SharedHeapRequest {
    pub worker: SharedName,
    pub heap: SharedName,
    pub consumer: SharedName,
    pub placements: *const PlacedBuffer,
    pub count: usize,
    pub local_cap: u64,
}

#[repr(C)]
pub struct PlacedRgba8Texture {
    pub offset: u64,
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
pub struct SharedMixedHeapRequest {
    pub heap: SharedHeapRequest,
    pub textures: *const PlacedRgba8Texture,
    pub texture_count: usize,
}

impl SharedMixedHeapRequest {
    /// # Safety
    /// The caller must keep the texture array readable and initialized.
    unsafe fn textures(&self, allow_empty: bool) -> Result<&[PlacedRgba8Texture], u32> {
        if self.texture_count == 0 && allow_empty {
            return Ok(&[]);
        }
        if self.textures.is_null()
            || !self.textures.is_aligned()
            || !(1..=64).contains(&self.texture_count)
        {
            return Err(INVALID_ARGUMENT);
        }
        // SAFETY: the caller keeps the checked range live and initialized.
        Ok(unsafe { std::slice::from_raw_parts(self.textures, self.texture_count) })
    }
}

fn texture_placements(textures: &[PlacedRgba8Texture]) -> Vec<(u64, [u32; 2])> {
    textures
        .iter()
        .map(|texture| (texture.offset, [texture.width, texture.height]))
        .collect()
}

struct OwnedHeapRequest {
    worker: String,
    heap: String,
    done: String,
    placements: Vec<(u64, usize)>,
    cap: u64,
}

impl OwnedHeapRequest {
    /// # Safety
    /// All input ranges referenced by the request must be readable and immutable.
    unsafe fn copy(request: &SharedHeapRequest, allow_empty: bool) -> Result<Self, u32> {
        if request.count > 64
            || (request.count == 0 && !allow_empty)
            || (request.count != 0
                && (request.placements.is_null() || !request.placements.is_aligned()))
        {
            return Err(INVALID_ARGUMENT);
        }
        let own_name = |name: SharedName| {
            if name.bytes.is_null() || !(1..=MAX_PATH_BYTES).contains(&name.length) {
                return Err(INVALID_ARGUMENT);
            }
            // SAFETY: the caller keeps the bounded name range readable.
            unsafe { copy_path(name.bytes, name.length) }
        };
        let placements = if request.count == 0 {
            &[]
        } else {
            // SAFETY: the caller provides initialized aligned entries for the checked count.
            unsafe { std::slice::from_raw_parts(request.placements, request.count) }
        };
        let placements = placements
            .iter()
            .map(|placement| {
                let width = usize::try_from(placement.width).map_err(|_| INVALID_ARGUMENT)?;
                Ok((placement.offset, width))
            })
            .collect::<Result<_, u32>>()?;
        Ok(Self {
            worker: own_name(request.worker)?,
            heap: own_name(request.heap)?,
            done: own_name(request.consumer)?,
            placements,
            cap: request.local_cap,
        })
    }
}

/// Open a named heap that remains available after the call completes.
///
/// # Safety
/// The request and its ranges must be live, initialized and readable.
/// The outputs must be aligned, writable, and disjoint from all other inputs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_heap_open(
    pool_handle: u64,
    request: *const SharedHeapRequest,
    handle: *mut u64,
    bytes: *mut u64,
) -> u32 {
    // SAFETY: the caller provides valid inputs and disjoint writable outputs.
    unsafe { open_heap(pool_handle, request, &[], handle, bytes, None) }
}

/// Open a persistent Tier 2 heap for placed buffers and RGBA8 textures.
///
/// # Safety
/// The request and its arrays must be aligned, initialized and readable.
/// The outputs must be aligned, writable, and disjoint from all other inputs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_mixed_heap_open(
    pool_handle: u64,
    request: *const SharedMixedHeapRequest,
    handle: *mut u64,
    bytes: *mut u64,
) -> u32 {
    if request.is_null() || !request.is_aligned() {
        return INVALID_ARGUMENT;
    }
    // SAFETY: the caller guarantees a readable request and texture array.
    let request = unsafe { &*request };
    // SAFETY: the caller keeps the checked texture array live for this call.
    let textures = match unsafe { request.textures(false) } {
        Ok(textures) => textures,
        Err(error) => return error,
    };
    // SAFETY: the caller provides valid inputs and disjoint writable outputs.
    unsafe { open_heap(pool_handle, &request.heap, textures, handle, bytes, None) }
}

/// Open a persistent mixed heap and return VUMA-selected byte offsets.
///
/// # Safety
/// The request and its arrays must be aligned, initialized and readable.
/// The outputs must be aligned, writable, and disjoint from all other inputs
/// and outputs. The offsets array must hold at least `offset_capacity` entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_packed_mixed_heap_open(
    pool_handle: u64,
    request: *const SharedMixedHeapRequest,
    handle: *mut u64,
    bytes: *mut u64,
    offsets: *mut u64,
    offset_capacity: usize,
) -> u32 {
    if request.is_null() || !request.is_aligned() || offsets.is_null() || !offsets.is_aligned() {
        return INVALID_ARGUMENT;
    }
    // SAFETY: the caller guarantees a readable initialized request.
    let request = unsafe { &*request };
    // SAFETY: the caller keeps the checked texture array live for this call.
    let textures = match unsafe { request.textures(true) } {
        Ok(textures) => textures,
        Err(error) => return error,
    };
    if request.heap.count > 64
        || (request.heap.count == 0 && textures.is_empty())
        || offset_capacity < request.heap.count + textures.len()
    {
        return INVALID_ARGUMENT;
    }
    // SAFETY: the caller provides valid inputs and disjoint writable outputs;
    // capacity covers all the offsets this operation can write.
    unsafe {
        open_heap(
            pool_handle,
            &request.heap,
            textures,
            handle,
            bytes,
            Some(offsets),
        )
    }
}

unsafe fn open_heap(
    pool_handle: u64,
    request: *const SharedHeapRequest,
    textures: &[PlacedRgba8Texture],
    handle: *mut u64,
    bytes: *mut u64,
    offsets: Option<*mut u64>,
) -> u32 {
    if request.is_null()
        || !request.is_aligned()
        || handle.is_null()
        || !handle.is_aligned()
        || bytes.is_null()
        || !bytes.is_aligned()
        || handle == bytes
    {
        return INVALID_ARGUMENT;
    }
    status(catch_unwind(|| {
        let pool = SHARED_POOLS
            .lock()
            .map_err(|_| super::PANIC)?
            .get(&pool_handle)
            .cloned()
            .ok_or(INVALID_ARGUMENT)?;
        // SAFETY: the caller guarantees readable initialized input ranges.
        let request = unsafe { OwnedHeapRequest::copy(&*request, offsets.is_some()) }?;
        let id = NEXT_HEAP
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| super::MEMORY_ERROR)?;
        let worker = Path::new(&request.worker);
        let names = [request.heap.as_str(), request.done.as_str()];
        let (lease, layout) = if offsets.is_some() {
            let widths: Vec<_> = request.placements.iter().map(|&(_, width)| width).collect();
            let dimensions: Vec<_> = textures
                .iter()
                .map(|texture| [texture.width, texture.height])
                .collect();
            let (lease, layout) = PersistentPlacedHeap::open_packed_mixed(
                pool,
                worker,
                names,
                &widths,
                &dimensions,
                request.cap,
            )
            .map_err(mixed_heap_error)?;
            (lease, Some(layout))
        } else if textures.is_empty() {
            PersistentPlacedHeap::open(pool, worker, names, &request.placements, request.cap)
                .map(|lease| (lease, None))
                .map_err(persistent_error)?
        } else {
            PersistentPlacedHeap::open_mixed(
                pool,
                worker,
                names,
                &request.placements,
                &texture_placements(textures),
                request.cap,
            )
            .map(|lease| (lease, None))
            .map_err(mixed_heap_error)?
        };
        let size = lease.bytes;
        PERSISTENT_HEAPS
            .lock()
            .map_err(|_| super::PANIC)?
            .insert(id, NativeHeap::Fixed(lease));
        // SAFETY: the caller provides disjoint aligned writable outputs.
        unsafe {
            handle.write(id);
            bytes.write(size);
            if let (Some(offsets), Some(layout)) = (offsets, layout) {
                for (index, offset) in layout
                    .buffer_offsets
                    .into_iter()
                    .chain(layout.texture_offsets)
                    .enumerate()
                {
                    offsets.add(index).write(offset);
                }
            }
        }
        Ok(())
    }))
}

/// Retire the heap. This consumes the handle even if confirmation fails.
#[unsafe(no_mangle)]
pub extern "C" fn vuma_adapter_shared_heap_close(handle: u64) -> u32 {
    status(catch_unwind(|| retire_heap(handle)))
}

fn retire_heap(handle: u64) -> Result<(), u32> {
    let heap = {
        let mut heaps = PERSISTENT_HEAPS.lock().map_err(|_| super::PANIC)?;
        if let Some(NativeHeap::Arena(arena)) = heaps.get(&handle) {
            if Arc::strong_count(arena) != 1 {
                return Err(BUSY);
            }
        }
        heaps.remove(&handle).ok_or(INVALID_ARGUMENT)?
    };
    match heap {
        NativeHeap::Fixed(lease) => lease.retire(),
        NativeHeap::Arena(arena) => Arc::into_inner(arena)
            .expect("exclusive arena removed from registry")
            .into_inner()
            .map_err(|_| super::PANIC)?
            .retire(),
    }
    .map_err(persistent_error)
}

/// Keep the heap live while the consumer fence is pending.
#[unsafe(no_mangle)]
pub extern "C" fn vuma_adapter_shared_heap_try_close(handle: u64) -> u32 {
    status(catch_unwind(|| {
        let probe = {
            let heaps = PERSISTENT_HEAPS.lock().map_err(|_| super::PANIC)?;
            match heaps.get(&handle).ok_or(INVALID_ARGUMENT)? {
                NativeHeap::Fixed(lease) => lease.retirement_probe(),
                NativeHeap::Arena(arena) => arena
                    .try_lock()
                    .map_err(|error| match error {
                        std::sync::TryLockError::WouldBlock => BUSY,
                        std::sync::TryLockError::Poisoned(_) => super::PANIC,
                    })?
                    .retirement_probe(),
            }
        };
        if !probe.is_ready().map_err(persistent_error)? {
            return Err(BUSY);
        }
        retire_heap(handle)
    }))
}

/// Open a heap for incrementally placed buffers.
///
/// # Safety
/// The request and referenced names must be aligned, initialized and readable.
/// The output must be aligned, writable, and disjoint from all inputs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_buffer_arena_open(
    pool_handle: u64,
    request: *const SharedHeapRequest,
    bytes: u64,
    handle: *mut u64,
) -> u32 {
    // SAFETY: the caller keeps the request and all output storage valid.
    unsafe { open_buffer_arena(pool_handle, request, bytes, handle, false) }
}

/// Open an arena with generation-checked buffer retirement.
///
/// # Safety
/// The request and referenced names must be aligned, initialized and readable.
/// The output must be aligned, writable, and disjoint from all inputs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_buffer_arena_open_reusable(
    pool_handle: u64,
    request: *const SharedHeapRequest,
    bytes: u64,
    handle: *mut u64,
) -> u32 {
    // SAFETY: the caller keeps the request and all output storage valid.
    unsafe { open_buffer_arena(pool_handle, request, bytes, handle, true) }
}

unsafe fn open_buffer_arena(
    pool_handle: u64,
    request: *const SharedHeapRequest,
    bytes: u64,
    handle: *mut u64,
    reusable: bool,
) -> u32 {
    if request.is_null() || !request.is_aligned() || handle.is_null() || !handle.is_aligned() {
        return INVALID_ARGUMENT;
    }
    status(catch_unwind(|| {
        // SAFETY: the caller keeps the initialized request readable.
        let request = unsafe { &*request };
        if request.count != 0 {
            return Err(INVALID_ARGUMENT);
        }
        // SAFETY: the caller keeps all referenced name ranges readable.
        let request = unsafe { OwnedHeapRequest::copy(request, true) }?;
        let pool = SHARED_POOLS
            .lock()
            .map_err(|_| super::PANIC)?
            .get(&pool_handle)
            .cloned()
            .ok_or(INVALID_ARGUMENT)?;
        let id = NEXT_HEAP
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| super::MEMORY_ERROR)?;
        let open = if reusable {
            PlacedBufferArena::open_reusable
        } else {
            PlacedBufferArena::open
        };
        let arena = open(
            pool,
            Path::new(&request.worker),
            [&request.heap, &request.done],
            bytes,
            request.cap,
        )
        .map_err(persistent_error)?;
        PERSISTENT_HEAPS
            .lock()
            .map_err(|_| super::PANIC)?
            .insert(id, NativeHeap::Arena(Arc::new(Mutex::new(arena))));
        // SAFETY: the caller provides aligned, exclusive writable storage.
        unsafe { handle.write(id) };
        Ok(())
    }))
}

/// Assign an offset to a new buffer in an open arena.
///
/// # Safety
/// The output pointer is aligned, writable, and exclusive for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_buffer_arena_place(
    handle: u64,
    width: u64,
    offset: *mut u64,
) -> u32 {
    if offset.is_null() || !offset.is_aligned() {
        return INVALID_ARGUMENT;
    }
    status(catch_unwind(|| {
        let arena = buffer_arena(handle)?;
        let width = usize::try_from(width).map_err(|_| INVALID_ARGUMENT)?;
        let value = arena
            .lock()
            .map_err(|_| super::PANIC)?
            .place_buffer(width)
            .map_err(persistent_error)?;
        // SAFETY: the caller provides aligned, exclusive writable storage.
        unsafe { offset.write(value) };
        Ok(())
    }))
}

fn buffer_arena(handle: u64) -> Result<Arc<Mutex<PlacedBufferArena>>, u32> {
    let heaps = PERSISTENT_HEAPS.lock().map_err(|_| super::PANIC)?;
    match heaps.get(&handle) {
        Some(NativeHeap::Arena(arena)) => Ok(Arc::clone(arena)),
        _ => Err(INVALID_ARGUMENT),
    }
}

/// Assign an offset and token in a reusable arena.
///
/// # Safety
/// The output pointer is aligned, writable, and exclusive for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_buffer_arena_place_tracked(
    handle: u64,
    width: u64,
    output: *mut ArenaBuffer,
) -> u32 {
    if output.is_null() || !output.is_aligned() {
        return INVALID_ARGUMENT;
    }
    status(catch_unwind(|| {
        let arena = buffer_arena(handle)?;
        let width = usize::try_from(width).map_err(|_| INVALID_ARGUMENT)?;
        let buffer = arena
            .lock()
            .map_err(|_| super::PANIC)?
            .place_tracked_buffer(width)
            .map_err(persistent_error)?;
        // SAFETY: the caller provides aligned, exclusive writable storage.
        unsafe { output.write(buffer) };
        Ok(())
    }))
}

/// Reserve a consumer fence value for the tracked buffer.
///
/// # Safety
/// The output pointer is aligned, writable, and exclusive for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_buffer_arena_reserve_fence(
    handle: u64,
    buffer: ArenaBuffer,
    output: *mut u64,
) -> u32 {
    if output.is_null() || !output.is_aligned() {
        return INVALID_ARGUMENT;
    }
    status(catch_unwind(|| {
        let arena = buffer_arena(handle)?;
        let value = arena
            .lock()
            .map_err(|_| super::PANIC)?
            .reserve_buffer_fence(buffer)
            .map_err(persistent_error)?;
        // SAFETY: the caller provides aligned, exclusive writable storage.
        unsafe { output.write(value) };
        Ok(())
    }))
}

/// Queue a range for collection after its reserved signal has been submitted.
#[unsafe(no_mangle)]
pub extern "C" fn vuma_adapter_shared_buffer_arena_defer_release(
    handle: u64,
    buffer: ArenaBuffer,
) -> u32 {
    status(catch_unwind(|| {
        let arena = buffer_arena(handle)?;
        let result = arena
            .lock()
            .map_err(|_| super::PANIC)?
            .defer_buffer_release(buffer);
        result.map_err(persistent_error)
    }))
}

/// Reclaim queued ranges and report how many were returned to the arena.
///
/// # Safety
/// The output pointer is aligned, writable, and exclusive for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_buffer_arena_collect(
    handle: u64,
    output: *mut u64,
) -> u32 {
    if output.is_null() || !output.is_aligned() {
        return INVALID_ARGUMENT;
    }
    status(catch_unwind(|| {
        let arena = buffer_arena(handle)?;
        let count = arena
            .lock()
            .map_err(|_| super::PANIC)?
            .collect_completed_buffers()
            .map_err(persistent_error)?;
        // SAFETY: the caller provides aligned, exclusive writable storage.
        unsafe { output.write(count) };
        Ok(())
    }))
}

/// Retire the range identified by a tracked buffer token.
#[unsafe(no_mangle)]
pub extern "C" fn vuma_adapter_shared_buffer_arena_release(
    handle: u64,
    buffer: ArenaBuffer,
    completed_at: u64,
) -> u32 {
    status(catch_unwind(|| {
        let arena = buffer_arena(handle)?;
        let result = arena
            .lock()
            .map_err(|_| super::PANIC)?
            .release_buffer(buffer, completed_at);
        result.map_err(|error| {
            if error.kind() == io::ErrorKind::WouldBlock {
                BUSY
            } else {
                persistent_error(error)
            }
        })
    }))
}

/// Lease a VUMA-owned heap and call the native consumer after publication.
///
/// # Safety
///
/// All inputs must be initialized, readable, and immutable for the call.
/// The request and placement array must be aligned. The callback and context
/// must be valid on the exchange thread. The callback must not unwind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_heap_allocate(
    mode: u32,
    pool_handle: u64,
    request: *const SharedHeapRequest,
    consumer: Option<SharedConsumer>,
    context: usize,
) -> u32 {
    // SAFETY: the caller keeps the request, placements and callback valid.
    unsafe { allocate_heap(mode, pool_handle, request, &[], consumer, context) }
}

/// Lease one heap for buffers and single-mip sampled RGBA8 textures.
///
/// # Safety
/// The request and its arrays must be aligned, initialized and readable
/// throughout the call. The callback and context must be valid on the
/// exchange thread. The callback must not unwind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_mixed_heap_allocate(
    mode: u32,
    pool_handle: u64,
    request: *const SharedMixedHeapRequest,
    consumer: Option<SharedConsumer>,
    context: usize,
) -> u32 {
    if request.is_null() || !request.is_aligned() {
        return INVALID_ARGUMENT;
    }
    // SAFETY: the caller provides a readable, initialized request.
    let request = unsafe { &*request };
    // SAFETY: the caller keeps the checked texture array live for this call.
    let textures = match unsafe { request.textures(false) } {
        Ok(textures) => textures,
        Err(error) => return error,
    };
    // SAFETY: all borrowed inputs and the callback remain valid for this call.
    unsafe {
        allocate_heap(
            mode,
            pool_handle,
            &request.heap,
            textures,
            consumer,
            context,
        )
    }
}

unsafe fn allocate_heap(
    mode: u32,
    pool_handle: u64,
    request: *const SharedHeapRequest,
    textures: &[PlacedRgba8Texture],
    consumer: Option<SharedConsumer>,
    context: usize,
) -> u32 {
    let Some(consumer) = consumer else {
        return INVALID_ARGUMENT;
    };
    if request.is_null() || !request.is_aligned() || !matches!(mode, D3D12 | D3D12_REQUIRE_DEBUG) {
        return INVALID_ARGUMENT;
    }
    status(catch_unwind(|| {
        let pool = SHARED_POOLS
            .lock()
            .map_err(|_| super::PANIC)?
            .get(&pool_handle)
            .cloned()
            .ok_or(INVALID_ARGUMENT)?;
        // SAFETY: the caller guarantees readable initialized input ranges.
        let request = unsafe { OwnedHeapRequest::copy(&*request, false) }?;
        let worker = Path::new(&request.worker);
        let names = [request.heap.as_str(), request.done.as_str()];
        let use_heap = |bytes, debug: bool| {
            if mode == D3D12_REQUIRE_DEBUG && !debug {
                return Err(io::Error::other("D3D12 debug layer required"));
            }
            // SAFETY: the caller keeps the callback valid on this exchange thread.
            if unsafe { consumer(context, 1, bytes) } == 0 {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "native heap consumer rejected the handoff",
                ))
            }
        };
        let result = if textures.is_empty() {
            pool.with_placed_buffer_heap(worker, names, &request.placements, request.cap, use_heap)
        } else {
            pool.with_placed_mixed_heap(
                worker,
                names,
                &request.placements,
                &texture_placements(textures),
                request.cap,
                use_heap,
            )
        };
        result.map_err(|error| {
            if error.kind() == io::ErrorKind::Interrupted {
                CALLBACK_ERROR
            } else if !textures.is_empty() {
                mixed_heap_error(error)
            } else {
                persistent_error(error)
            }
        })
    }))
}

/// Share a VUMA-owned buffer for the duration of a native consumer callback.
///
/// # Safety
///
/// The request must be aligned, and all input ranges must be live, initialized
/// and immutable until the call returns. The callback and any context it uses
/// must remain valid on the exchange thread. It must not unwind, and it must
/// finish GPU use and release imported references before returning.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_allocate(
    mode: u32,
    request: *const SharedRequest,
    consumer: Option<SharedConsumer>,
    context: usize,
) -> u32 {
    let Some(consumer) = consumer else {
        return INVALID_ARGUMENT;
    };
    if request.is_null() || !request.is_aligned() || !matches!(mode, D3D12 | D3D12_REQUIRE_DEBUG) {
        return INVALID_ARGUMENT;
    }
    status(catch_unwind(|| {
        // SAFETY: the C contract guarantees a live initialized request with
        // correct alignment, checked before dereferencing.
        let request = unsafe { &*request };
        if request.initial.is_null()
            || !(PAYLOAD_BYTES..=1024 * 1024).contains(&request.initial_length)
        {
            return Err(INVALID_ARGUMENT);
        }
        let mut names = Vec::with_capacity(4);
        for name in [
            request.worker,
            request.resource,
            request.producer,
            request.consumer,
        ] {
            if name.bytes.is_null() || !(1..=MAX_PATH_BYTES).contains(&name.length) {
                return Err(INVALID_ARGUMENT);
            }
            // SAFETY: input ranges are readable under the C contract, and
            // copy_path returns independent owned storage.
            names.push(unsafe { copy_path(name.bytes, name.length) }?);
        }
        let [worker, resource, producer, done]: [String; 4] =
            names.try_into().map_err(|_| INVALID_ARGUMENT)?;
        // SAFETY: length is bounded above and the caller promises a live
        // initialized immutable buffer for the entire call.
        let initial =
            unsafe { std::slice::from_raw_parts(request.initial, request.initial_length) };
        with_fenced_shared_buffer(
            Path::new(&worker),
            &resource,
            &producer,
            &done,
            request.local_cap,
            initial,
            |allocation| {
                if mode == D3D12_REQUIRE_DEBUG && !allocation.debug_layer {
                    return Err(io::Error::other("D3D12 debug layer required"));
                }
                // SAFETY: the client supplies a valid callback and context
                // for this thread and keeps both alive for the scoped call.
                let code =
                    unsafe { consumer(context, allocation.ready, allocation.allocation_bytes) };
                if code == 0 {
                    Ok(())
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "native consumer rejected the allocation",
                    ))
                }
            },
        )
        .map_err(|error| match error.kind() {
            io::ErrorKind::InvalidInput => INVALID_ARGUMENT,
            io::ErrorKind::InvalidData => VERIFY_ERROR,
            io::ErrorKind::WouldBlock => BUDGET_DENIED,
            io::ErrorKind::Interrupted => CALLBACK_ERROR,
            _ => HARDWARE_ERROR,
        })
    }))
}

#[repr(C)]
pub struct SharedShaderBuffer {
    pub resource: SharedName,
    pub producer: SharedName,
    pub consumer: SharedName,
    pub initial: *const u8,
    pub initial_length: usize,
}

#[repr(C)]
pub struct SharedShaderSession {
    pub worker: SharedName,
    pub buffers: *const SharedShaderBuffer,
    pub buffer_count: usize,
    pub local_cap: u64,
}

pub type SharedNextSlot = unsafe extern "C" fn(context: usize) -> u32;
pub type SharedShaderUse = unsafe extern "C" fn(context: usize, slot: u32, ready: u64) -> u32;

/// Run a live shader residency session for a native client. The source callback
/// returns a slot index or UINT32_MAX to end the session. Both callbacks run on
/// the calling thread. A successful use callback leaves the resource in COMMON
/// state and signals its consumer fence before releasing all imported objects.
///
/// # Safety
///
/// The request and descriptor array must be aligned. All input ranges must be
/// initialized, readable, and immutable for the call. The callbacks and their
/// context must remain valid, must not unwind, and must comply with the GPU
/// handoff contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_shader_live(
    request: *const SharedShaderSession,
    next_slot: Option<SharedNextSlot>,
    use_buffer: Option<SharedShaderUse>,
    context: usize,
) -> u32 {
    let (Some(next_slot), Some(use_buffer)) = (next_slot, use_buffer) else {
        return INVALID_ARGUMENT;
    };
    // SAFETY: the exported contract supplies live input pointers for this call.
    unsafe {
        with_shader_session(request, |worker, cap, buffers| {
            run_live_shader_residency(
                Path::new(worker),
                cap,
                buffers,
                || {
                    // SAFETY: both callbacks and the context remain valid on this calling thread.
                    let slot = next_slot(context);
                    Ok((slot != u32::MAX).then_some(slot as usize))
                },
                |slot, ready| {
                    // SAFETY: the callback and context stay valid, and the scheduler supplies a slot below 8.
                    let result = use_buffer(context, slot as u32, ready);
                    if result == 0 {
                        Ok(())
                    } else {
                        Err(io::Error::new(
                            io::ErrorKind::Interrupted,
                            "native shader client rejected the handoff",
                        ))
                    }
                },
                |_| {},
            )
        })
    }
}

#[repr(C)]
pub struct SharedReadRequest {
    pub worker: SharedName,
    pub resource: SharedName,
    pub fence: SharedName,
    pub ready: u64,
    pub offset: u64,
}

/// Copy shared GPU output through VUMA-owned readback storage. Failure leaves
/// the caller's output unchanged.
///
/// # Safety
///
/// The request must be aligned with live, immutable name inputs. Output must
/// point to `length` bytes of exclusive writable storage disjoint from the
/// request and name ranges. Hold the resource and fence alive and keep the
/// buffer in COMMON, with no competing GPU operations, throughout the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_read(
    mode: u32,
    request: *const SharedReadRequest,
    output: *mut u8,
    length: usize,
) -> u32 {
    if request.is_null()
        || !request.is_aligned()
        || output.is_null()
        || !(1..=1024 * 1024).contains(&length)
        || !matches!(mode, D3D12 | D3D12_REQUIRE_DEBUG)
    {
        return INVALID_ARGUMENT;
    }
    status(catch_unwind(|| {
        // SAFETY: the C contract guarantees a live initialized request.
        let request = unsafe { &*request };
        let get_name = |name: SharedName| {
            if name.bytes.is_null() || !(1..=MAX_PATH_BYTES).contains(&name.length) {
                return Err(INVALID_ARGUMENT);
            }
            // SAFETY: the bounded input range is readable and immutable under the C contract.
            unsafe { copy_path(name.bytes, name.length) }
        };
        let worker = get_name(request.worker)?;
        let resource = get_name(request.resource)?;
        let fence = get_name(request.fence)?;
        let read = read_shared_range(
            Path::new(&worker),
            &resource,
            &fence,
            request.ready,
            request.offset,
            length,
        )
        .map_err(|error| match error.kind() {
            io::ErrorKind::InvalidInput => INVALID_ARGUMENT,
            io::ErrorKind::InvalidData => VERIFY_ERROR,
            _ => HARDWARE_ERROR,
        })?;
        if mode == D3D12_REQUIRE_DEBUG && !read.debug_layer {
            return Err(HARDWARE_ERROR);
        }
        // SAFETY: the caller supplies exclusive writable storage of this length.
        // The worker returned exactly that length in a distinct owned allocation.
        unsafe { std::ptr::copy_nonoverlapping(read.bytes.as_ptr(), output, length) };
        Ok(())
    }))
}

#[repr(C)]
pub struct SharedShaderMember {
    pub slot: u32,
    pub reserved: u32,
    pub ready: u64,
}

pub type SharedNextGroup = unsafe extern "C" fn(context: usize) -> u32;
pub type SharedShaderGroupUse =
    unsafe extern "C" fn(context: usize, members: *const SharedShaderMember, count: usize) -> u32;

/// Run a native shader session with a group of live buffers per dispatch.
/// The source returns a slot bitmask, or zero to finish. Member receipts are
/// in ascending slot order and are valid only during the consumer callback.
///
/// # Safety
///
/// The request and its descriptors obey the input contract of
/// `vuma_adapter_shared_shader_live`. The callbacks run on the calling thread,
/// must not unwind, and must finish GPU use, signal fences, and release every
/// imported object before returning success. The consumer must only read the
/// supplied member array during the callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_shared_shader_groups(
    request: *const SharedShaderSession,
    next_group: Option<SharedNextGroup>,
    use_group: Option<SharedShaderGroupUse>,
    context: usize,
) -> u32 {
    let (Some(next_group), Some(use_group)) = (next_group, use_group) else {
        return INVALID_ARGUMENT;
    };
    // SAFETY: the exported contract supplies live input pointers and callbacks.
    unsafe {
        with_shader_session(request, |worker, cap, buffers| {
            run_live_shader_groups(
                Path::new(worker),
                cap,
                buffers,
                || {
                    let mask = next_group(context);
                    if mask >= 1u32 << buffers.len() {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "unknown slot in shader group",
                        ));
                    }
                    Ok((mask != 0).then(|| {
                        (0..buffers.len())
                            .filter(|slot| mask & (1 << slot) != 0)
                            .collect()
                    }))
                },
                |group| {
                    let members: Vec<_> = group
                        .iter()
                        .map(|member| SharedShaderMember {
                            slot: member.slot as u32,
                            reserved: 0,
                            ready: member.ready,
                        })
                        .collect();
                    if use_group(context, members.as_ptr(), members.len()) == 0 {
                        Ok(())
                    } else {
                        Err(io::Error::new(
                            io::ErrorKind::Interrupted,
                            "native shader client rejected the group",
                        ))
                    }
                },
                |_| {},
            )
        })
    }
}

/// # Safety
/// request and its pointed-to input data must satisfy the exported input contract.
unsafe fn with_shader_session(
    request: *const SharedShaderSession,
    run: impl FnOnce(&str, u64, &[SharedBufferRequest<'_>]) -> io::Result<()> + std::panic::UnwindSafe,
) -> u32 {
    if request.is_null() || !request.is_aligned() {
        return INVALID_ARGUMENT;
    }
    status(catch_unwind(|| {
        // SAFETY: the C contract guarantees a live initialized request.
        let request = unsafe { &*request };
        if request.buffers.is_null()
            || !request.buffers.is_aligned()
            || !(1..=8).contains(&request.buffer_count)
        {
            return Err(INVALID_ARGUMENT);
        }
        let copy_name = |name: SharedName| {
            if name.bytes.is_null() || !(1..=MAX_PATH_BYTES).contains(&name.length) {
                return Err(INVALID_ARGUMENT);
            }
            // SAFETY: the C contract guarantees this bounded range is readable.
            unsafe { copy_path(name.bytes, name.length) }
        };
        let worker = copy_name(request.worker)?;
        // SAFETY: array bounds and alignment are checked above. The caller
        // keeps all descriptors initialized and immutable for the call.
        let descriptors =
            unsafe { std::slice::from_raw_parts(request.buffers, request.buffer_count) };
        let mut sources = Vec::with_capacity(descriptors.len());
        for buffer in descriptors {
            if buffer.initial.is_null()
                || !(PAYLOAD_BYTES..=1024 * 1024).contains(&buffer.initial_length)
            {
                return Err(INVALID_ARGUMENT);
            }
            let names = [
                copy_name(buffer.resource)?,
                copy_name(buffer.producer)?,
                copy_name(buffer.consumer)?,
            ];
            // SAFETY: this bounded initialized payload remains immutable
            // and readable for the call under the C contract.
            let initial =
                unsafe { std::slice::from_raw_parts(buffer.initial, buffer.initial_length) };
            sources.push((names, initial));
        }
        let buffers: Vec<_> = sources
            .iter()
            .map(|(names, initial)| SharedBufferRequest {
                names: names.each_ref().map(String::as_str),
                initial,
            })
            .collect();

        run(&worker, request.local_cap, &buffers).map_err(|error| match error.kind() {
            io::ErrorKind::InvalidInput => INVALID_ARGUMENT,
            io::ErrorKind::InvalidData => VERIFY_ERROR,
            io::ErrorKind::WouldBlock => BUDGET_DENIED,
            io::ErrorKind::Interrupted => CALLBACK_ERROR,
            _ => HARDWARE_ERROR,
        })
    }))
}
