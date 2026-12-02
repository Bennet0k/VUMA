// SPDX-License-Identifier: MPL-2.0

use super::{
    catch_unwind, owned_paths, status, D3D12, D3D12_REQUIRE_DEBUG, HARDWARE_ERROR,
    INVALID_ARGUMENT, MEMORY_ERROR, PANIC, VERIFY_ERROR,
};
use std::{
    collections::BTreeMap,
    io,
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};
use vuma_core::{workload, Backend};
use vuma_d3d12::queues::{SessionPool, MAX_JOBS};

const BATCH_BYTES: usize = MAX_JOBS * workload::PAYLOAD_BYTES;
const BUSY: u32 = 6;
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static QUEUES: Mutex<BTreeMap<u64, Arc<QueueHandle>>> = Mutex::new(BTreeMap::new());

struct QueueHandle {
    pool: SessionPool,
    require_debug: bool,
}

#[repr(C)]
pub struct QueueReceipt {
    pub generation: u64,
    pub copy_fence: u64,
    pub compute_fence: u64,
}

/// Open an exclusive two-buffer queue using the specified worker and shader.
/// The returned handle is valid until closed within the current library instance.
///
/// # Safety
///
/// Both paths must point to the supplied number of readable bytes. The handle
/// pointer must be writable and correctly aligned for a u64. All ranges must
/// remain live throughout the call and must be protected from concurrent writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_queue_open(
    mode: u32,
    worker: *const u8,
    worker_length: usize,
    shader: *const u8,
    shader_length: usize,
    handle: *mut u64,
) -> u32 {
    if handle.is_null() || !matches!(mode, D3D12 | D3D12_REQUIRE_DEBUG) {
        return INVALID_ARGUMENT;
    }
    status(catch_unwind(|| {
        // SAFETY: the C contract guarantees both readable path ranges. They
        // are copied into owned strings before the handle is written.
        let (worker, shader) =
            unsafe { owned_paths(worker, worker_length, shader, shader_length) }?;
        let pool =
            SessionPool::new(Path::new(&worker), Path::new(&shader)).map_err(worker_error)?;
        let require_debug = mode == D3D12_REQUIRE_DEBUG;
        let lease = pool.try_lease().map_err(worker_error)?;
        if require_debug && !lease.debug_layer() {
            return Err(HARDWARE_ERROR);
        }
        drop(lease);
        let id = NEXT_ID
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| MEMORY_ERROR)?;
        let entry = Arc::new(QueueHandle {
            pool,
            require_debug,
        });
        QUEUES.lock().map_err(|_| PANIC)?.insert(id, entry);
        // SAFETY: the caller provided an aligned, writable u64. The path
        // buffers and the Rust registry are independent of this write.
        unsafe { handle.write(id) };
        Ok(())
    }))
}

/// Transform two consecutive 4,096-byte buffers and return their completion fences.
/// Both outputs remain unchanged on error.
///
/// # Safety
///
/// The input buffer must contain initialized bytes and be writable for the
/// supplied length. The receipt must point to distinct, correctly aligned
/// writable storage. Both outputs must remain live and exclusively accessible
/// to this call throughout the operation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_queue_transform(
    handle: u64,
    buffer: *mut u8,
    length: usize,
    receipt: *mut QueueReceipt,
) -> u32 {
    if buffer.is_null() || receipt.is_null() || length != BATCH_BYTES {
        return INVALID_ARGUMENT;
    }
    status(catch_unwind(|| {
        let entry = QUEUES
            .lock()
            .map_err(|_| PANIC)?
            .get(&handle)
            .cloned()
            .ok_or(INVALID_ARGUMENT)?;
        let mut lease = entry.pool.try_lease().map_err(worker_error)?;
        if entry.require_debug && !lease.debug_layer() {
            return Err(HARDWARE_ERROR);
        }
        let mut inputs = [[0; workload::PAYLOAD_BYTES]; MAX_JOBS];
        // SAFETY: the caller owns exactly this many initialized bytes, and the
        // local scratch buffer is disjoint from the caller's memory.
        unsafe {
            std::ptr::copy_nonoverlapping(buffer, inputs.as_flattened_mut().as_mut_ptr(), length)
        };
        let completed = lease.submit(&inputs).map_err(worker_error)?;
        let bytes = completed.outputs.as_flattened();
        if bytes.len() != length {
            return Err(VERIFY_ERROR);
        }
        for (input, output) in inputs.iter().zip(&completed.outputs) {
            let reference =
                workload::run_with_input(Backend::Reference, input).map_err(|_| MEMORY_ERROR)?;
            if reference.output != *output {
                return Err(VERIFY_ERROR);
            }
        }
        let result = QueueReceipt {
            generation: lease.generation(),
            copy_fence: completed.copy_fence as u64,
            compute_fence: completed.compute_fence as u64,
        };
        // SAFETY: the C contract makes the two destinations writable and
        // disjoint. The source vector is owned by this call. No fallible work
        // follows the first write.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, length);
            receipt.write(result);
        }
        Ok(())
    }))
}

/// Retire an idle queue handle. A busy queue remains valid for a later retry.
/// Once retired, the handle remains invalid even if the worker exit fails.
#[unsafe(no_mangle)]
pub extern "C" fn vuma_adapter_queue_close(handle: u64) -> u32 {
    status(catch_unwind(|| {
        let entry = {
            let mut queues = QUEUES.lock().map_err(|_| PANIC)?;
            let entry = queues.get(&handle).ok_or(INVALID_ARGUMENT)?;
            // Other owners acquire their references while holding this lock.
            if Arc::strong_count(entry) != 1 {
                return Err(BUSY);
            }
            queues.remove(&handle).expect("handle checked under lock")
        };
        entry.pool.shutdown().map_err(worker_error)
    }))
}

fn worker_error(error: io::Error) -> u32 {
    if error.kind() == io::ErrorKind::WouldBlock {
        BUSY
    } else {
        HARDWARE_ERROR
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OK;

    #[test]
    fn closing_a_busy_handle_leaves_it_available() {
        let path = std::env::current_exe().unwrap();
        let entry = Arc::new(QueueHandle {
            pool: SessionPool::new(&path, &path).unwrap(),
            require_debug: false,
        });
        // The allocator never hands out u64::MAX.
        let id = u64::MAX;
        QUEUES.lock().unwrap().insert(id, Arc::clone(&entry));
        assert_eq!(vuma_adapter_queue_close(id), BUSY);
        drop(entry);
        assert_eq!(vuma_adapter_queue_close(id), OK);
        assert_eq!(vuma_adapter_queue_close(id), INVALID_ARGUMENT);
    }
}
