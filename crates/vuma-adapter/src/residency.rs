// SPDX-License-Identifier: MPL-2.0

use super::{
    copy_path, status, D3D12, D3D12_REQUIRE_DEBUG, HARDWARE_ERROR, INVALID_ARGUMENT,
    MAX_PATH_BYTES, VERIFY_ERROR,
};
use std::{io, panic::catch_unwind, path::Path};
use vuma_core::workload::PAYLOAD_BYTES;
use vuma_d3d12::residency::{self, PairRequest, Placement, Request, MAX_REQUESTS};

#[repr(C)]
pub struct ResidencyRequest {
    pub local_cap: u64,
    pub slot: u32,
    pub reserved: u32,
    pub bytes: [u8; PAYLOAD_BYTES],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct ResidencyReceipt {
    pub fence: u64,
    pub local_budget: u64,
    pub local_usage: u64,
    pub slot: u32,
    pub placement: u32,
    pub evicted_mask: u32,
    pub restored: u32,
}

/// Execute two buffer streams under one local memory policy. Receipts are
/// published together after the whole sequence has passed validation.
///
/// # Safety
///
/// The worker path and all request records must be readable and initialized.
/// The receipt array must be writable and correctly aligned for the same
/// number of records. All three ranges must remain live and disjoint, and the
/// caller must prevent concurrent mutation for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vuma_adapter_residency_pair(
    mode: u32,
    worker: *const u8,
    worker_length: usize,
    requests: *const ResidencyRequest,
    count: usize,
    receipts: *mut ResidencyReceipt,
) -> u32 {
    if !matches!(mode, D3D12 | D3D12_REQUIRE_DEBUG)
        || worker.is_null()
        || !(1..=MAX_PATH_BYTES).contains(&worker_length)
        || !(1..=MAX_REQUESTS).contains(&count)
        || requests.is_null()
        || !requests.is_aligned()
        || receipts.is_null()
        || !receipts.is_aligned()
    {
        return INVALID_ARGUMENT;
    }
    status(catch_unwind(|| {
        // SAFETY: the C contract guarantees readable initialized input ranges.
        // We validated the maximum lengths and request alignment above.
        let worker = unsafe { copy_path(worker, worker_length) }?;
        // SAFETY: this borrows exactly the initialized request records promised
        // by the caller. Receipt writes are deferred and target disjoint memory.
        let raw_requests = unsafe { std::slice::from_raw_parts(requests, count) };
        let requests = raw_requests
            .iter()
            .map(|request| {
                if request.slot > 1 || request.reserved != 0 {
                    return Err(INVALID_ARGUMENT);
                }
                Ok(PairRequest {
                    slot: request.slot as u8,
                    request: Request {
                        local_cap: request.local_cap,
                        bytes: request.bytes,
                    },
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let completed = residency::run_pair(Path::new(&worker), &requests).map_err(|error| {
            if error.kind() == io::ErrorKind::InvalidData {
                VERIFY_ERROR
            } else {
                HARDWARE_ERROR
            }
        })?;
        if mode == D3D12_REQUIRE_DEBUG && !completed.debug_layer {
            return Err(HARDWARE_ERROR);
        }
        if completed.steps.len() != count {
            return Err(VERIFY_ERROR);
        }
        let verified: Vec<_> = completed
            .steps
            .into_iter()
            .map(|step| ResidencyReceipt {
                fence: step.fence,
                local_budget: step.budget.local.bytes,
                local_usage: step.budget.local.usage,
                slot: u32::from(step.slot),
                placement: match step.placement {
                    Placement::Resident => 1,
                    Placement::Staged => 0,
                },
                evicted_mask: u32::from(step.evicted_mask),
                restored: u32::from(step.restored),
            })
            .collect();
        // SAFETY: the caller provided count aligned writable records distinct
        // from the owned vector. No fallible work follows publication.
        unsafe { std::ptr::copy_nonoverlapping(verified.as_ptr(), receipts, count) };
        Ok(())
    }))
}
