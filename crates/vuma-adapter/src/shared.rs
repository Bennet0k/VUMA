// SPDX-License-Identifier: MPL-2.0

use super::{
    copy_path, status, D3D12, D3D12_REQUIRE_DEBUG, HARDWARE_ERROR, INVALID_ARGUMENT,
    MAX_PATH_BYTES, VERIFY_ERROR,
};
use std::{io, panic::catch_unwind, path::Path};
use vuma_core::workload::PAYLOAD_BYTES;
use vuma_d3d12::shared::with_fenced_shared_buffer;

const BUDGET_DENIED: u32 = 7;
const CALLBACK_ERROR: u32 = 8;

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

pub type SharedConsumer =
    unsafe extern "C" fn(context: usize, ready: u64, allocation_bytes: u64) -> u32;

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
