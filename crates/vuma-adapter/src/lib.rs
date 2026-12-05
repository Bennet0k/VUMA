// SPDX-License-Identifier: MPL-2.0

#![deny(unsafe_op_in_unsafe_fn)]

mod queue;
mod residency;
mod shared;
pub use queue::{
    vuma_adapter_queue_close, vuma_adapter_queue_open, vuma_adapter_queue_transform, QueueReceipt,
};
pub use residency::{vuma_adapter_residency_pair, ResidencyReceipt, ResidencyRequest};
pub use shared::{
    vuma_adapter_shared_allocate, vuma_adapter_shared_buffer_arena_collect,
    vuma_adapter_shared_buffer_arena_defer_release, vuma_adapter_shared_buffer_arena_open,
    vuma_adapter_shared_buffer_arena_open_reusable, vuma_adapter_shared_buffer_arena_place,
    vuma_adapter_shared_buffer_arena_place_tracked, vuma_adapter_shared_buffer_arena_release,
    vuma_adapter_shared_buffer_arena_reserve_fence, vuma_adapter_shared_buffer_close,
    vuma_adapter_shared_buffer_open, vuma_adapter_shared_buffer_reuse,
    vuma_adapter_shared_heap_allocate, vuma_adapter_shared_heap_close,
    vuma_adapter_shared_heap_open, vuma_adapter_shared_heap_try_close,
    vuma_adapter_shared_mixed_heap_allocate, vuma_adapter_shared_mixed_heap_open,
    vuma_adapter_shared_packed_mixed_heap_open, vuma_adapter_shared_pool_budget,
    vuma_adapter_shared_pool_close, vuma_adapter_shared_pool_open,
    vuma_adapter_shared_pool_set_cap, vuma_adapter_shared_pool_used, vuma_adapter_shared_read,
    vuma_adapter_shared_render_target_cycle, vuma_adapter_shared_render_target_rgba32f_cycle,
    vuma_adapter_shared_render_target_rgba32f_cycles, vuma_adapter_shared_shader_groups,
    vuma_adapter_shared_shader_live, ArenaBuffer, PlacedBuffer, PlacedRgba8Texture, SharedConsumer,
    SharedHeapRequest, SharedMixedHeapRequest, SharedName, SharedNextGroup, SharedNextSlot,
    SharedPoolBudgetReceipt, SharedReadRequest, SharedRenderStep, SharedRenderTargetRequest,
    SharedRequest, SharedShaderBuffer, SharedShaderGroupUse, SharedShaderMember,
    SharedShaderSession, SharedShaderUse,
};

use std::{io, panic::catch_unwind, path::Path};
use vuma_core::{workload, Access, Backend, Runtime, Side};

const OK: u32 = 0;
const INVALID_ARGUMENT: u32 = 1;
const MEMORY_ERROR: u32 = 2;
const HARDWARE_ERROR: u32 = 3;
const VERIFY_ERROR: u32 = 4;
const PANIC: u32 = 5;
const REFERENCE: u32 = 0;
const D3D12: u32 = 1;
const D3D12_REQUIRE_DEBUG: u32 = 2;
const MAX_PATH_BYTES: usize = 32768;

#[unsafe(no_mangle)]
pub extern "C" fn vuma_adapter_abi_version() -> u32 {
    1
}

/// Transform a 4,096-byte in-place buffer. A nonzero result leaves it unchanged.
///
/// # Safety
///
/// `buffer` must point to `length` bytes of initialized, writable storage for
/// the entire call. For D3D12 mode each path pointer must refer to the supplied
/// number of initialized UTF-8 bytes. The caller must prevent concurrent
/// mutation of these ranges. Path buffers may overlap the payload because
/// they are copied before the payload is written. Reference mode ignores paths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_transform(
    buffer: *mut u8,
    length: usize,
    mode: u32,
    worker: *const u8,
    worker_length: usize,
    shader: *const u8,
    shader_length: usize,
) -> u32 {
    if buffer.is_null()
        || length != workload::PAYLOAD_BYTES
        || !matches!(mode, REFERENCE | D3D12 | D3D12_REQUIRE_DEBUG)
    {
        return INVALID_ARGUMENT;
    }
    let result = catch_unwind(|| {
        let paths = if mode != REFERENCE {
            // SAFETY: the C contract guarantees readable initialized ranges.
            // They are copied into owned strings before any payload write.
            Some(unsafe { owned_paths(worker, worker_length, shader, shader_length) }?)
        } else {
            None
        };
        let mut input = [0; workload::PAYLOAD_BYTES];
        // SAFETY: the caller supplies exactly this many initialized bytes.
        // Our private stack buffer is disjoint from the caller's allocation.
        unsafe { std::ptr::copy_nonoverlapping(buffer, input.as_mut_ptr(), length) };
        let reference =
            workload::run_with_input(Backend::Reference, &input).map_err(|_| MEMORY_ERROR)?;
        let output = if let Some((worker, shader)) = paths {
            hardware(
                &input,
                &reference.output,
                Path::new(&worker),
                Path::new(&shader),
                mode == D3D12_REQUIRE_DEBUG,
            )?
        } else {
            reference.output
        };
        if output.len() != length {
            return Err(VERIFY_ERROR);
        }
        // SAFETY: the validated caller buffer remains writable and is
        // disjoint from the owned output vector.
        unsafe { std::ptr::copy_nonoverlapping(output.as_ptr(), buffer, length) };
        Ok(())
    });
    status(result)
}

fn status(result: std::thread::Result<Result<(), u32>>) -> u32 {
    match result {
        Ok(Ok(())) => OK,
        Ok(Err(code)) => code,
        Err(_) => PANIC,
    }
}

/// Non-null path buffers must be readable for the supplied lengths.
unsafe fn owned_paths(
    worker: *const u8,
    worker_length: usize,
    shader: *const u8,
    shader_length: usize,
) -> Result<(String, String), u32> {
    if worker.is_null()
        || shader.is_null()
        || !(1..=MAX_PATH_BYTES).contains(&worker_length)
        || !(1..=MAX_PATH_BYTES).contains(&shader_length)
    {
        return Err(INVALID_ARGUMENT);
    }
    // SAFETY: pointer ranges are guaranteed by the caller and the lengths have
    // been checked. The returned strings do not borrow the caller's memory.
    unsafe {
        Ok((
            copy_path(worker, worker_length)?,
            copy_path(shader, shader_length)?,
        ))
    }
}

/// Caller has validated the length and guarantees a readable initialized range.
unsafe fn copy_path(pointer: *const u8, length: usize) -> Result<String, u32> {
    // SAFETY: the caller's contract supplies initialized storage for this range.
    let bytes = unsafe { std::slice::from_raw_parts(pointer, length) };
    let path = std::str::from_utf8(bytes).map_err(|_| INVALID_ARGUMENT)?;
    if path.contains('\0') {
        return Err(INVALID_ARGUMENT);
    }
    Ok(path.to_owned())
}

fn hardware(
    input: &[u8],
    expected: &[u8],
    worker: &Path,
    shader: &Path,
    require_debug: bool,
) -> Result<Vec<u8>, u32> {
    let mut runtime = Runtime::new(Backend::Lazy);
    let id = runtime
        .create_buffer(input.len() as u64)
        .map_err(|_| MEMORY_ERROR)?;
    let page = runtime.create_page().map_err(|_| MEMORY_ERROR)?;
    runtime
        .map_buffer_page(id, 0, page, Access::ReadWrite)
        .map_err(|_| MEMORY_ERROR)?;
    runtime
        .write_buffer(Side::Cpu, id, 0, input)
        .map_err(|_| MEMORY_ERROR)?;
    runtime
        .transform_buffer(id, 0, input.len(), |staging| {
            let completed = vuma_d3d12::execute(worker, shader, staging)?;
            if require_debug && !completed.debug_layer {
                return Err(io::Error::other("D3D12 debug layer required"));
            }
            if staging != expected {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "hardware output differs from reference",
                ));
            }
            Ok(())
        })
        .map_err(|error| match error {
            vuma_core::ExternalError::Memory(_) => MEMORY_ERROR,
            vuma_core::ExternalError::Backend(error)
                if error.kind() == io::ErrorKind::InvalidData =>
            {
                VERIFY_ERROR
            }
            vuma_core::ExternalError::Backend(_) => HARDWARE_ERROR,
        })?;
    let mut output = vec![0; input.len()];
    runtime
        .read_buffer(Side::Cpu, id, 0, &mut output)
        .map_err(|_| MEMORY_ERROR)?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_allocation_rejects_missing_callback() {
        // SAFETY: null inputs are rejected before anything is dereferenced.
        let result = unsafe { vuma_adapter_shared_allocate(D3D12, std::ptr::null(), None, 0) };
        assert_eq!(result, INVALID_ARGUMENT);
    }

    #[test]
    fn residency_pair_rejects_bad_slot_without_publishing() {
        let request = ResidencyRequest {
            local_cap: 0,
            slot: 2,
            reserved: 0,
            bytes: [0x5a; workload::PAYLOAD_BYTES],
        };
        let mut receipt = ResidencyReceipt {
            fence: 123,
            local_budget: 4,
            local_usage: 5,
            slot: 6,
            placement: 7,
            evicted_mask: 8,
            restored: 9,
        };
        let prior = receipt;
        let worker = b"missing-worker";
        // SAFETY: all three ranges are live and disjoint for this synchronous call.
        let code = unsafe {
            vuma_adapter_residency_pair(
                D3D12,
                worker.as_ptr(),
                worker.len(),
                &request,
                1,
                &mut receipt,
            )
        };
        assert_eq!(code, INVALID_ARGUMENT);
        assert_eq!(receipt, prior);
    }
    use std::ptr::null;

    #[test]
    fn reference_retains_abi_version_and_accepts_unused_paths() {
        let mut bytes = [31; workload::PAYLOAD_BYTES];
        let reference = workload::run_with_input(Backend::Reference, &bytes).unwrap();
        assert_eq!(vuma_adapter_abi_version(), 1);
        // SAFETY: the initialized array is writable and reference mode ignores the null paths.
        assert_eq!(
            unsafe {
                vuma_adapter_transform(
                    bytes.as_mut_ptr(),
                    bytes.len(),
                    REFERENCE,
                    null(),
                    0,
                    null(),
                    0,
                )
            },
            OK
        );
        assert_eq!(bytes.as_slice(), reference.output);
    }

    #[test]
    fn invalid_utf8_path_leaves_the_entire_caller_buffer_unchanged() {
        let mut bytes = [89; workload::PAYLOAD_BYTES];
        let worker = [0xff];
        let shader = b"shader.dxil";
        // SAFETY: both path ranges and the destination stay live throughout the call.
        assert_eq!(
            unsafe {
                vuma_adapter_transform(
                    bytes.as_mut_ptr(),
                    bytes.len(),
                    D3D12,
                    worker.as_ptr(),
                    worker.len(),
                    shader.as_ptr(),
                    shader.len(),
                )
            },
            INVALID_ARGUMENT
        );
        assert_eq!(bytes, [89; workload::PAYLOAD_BYTES]);
    }
}
