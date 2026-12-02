// SPDX-License-Identifier: MPL-2.0

use crate::{invalid_reply, run_worker};
use std::{io, ops::Range, path::Path};
use vuma_core::workload::PAYLOAD_BYTES;

pub struct Completed {
    pub debug_layer: bool,
    pub patch_bytes: usize,
    pub runs: usize,
}

/// Initialize a native buffer, apply only the supplied byte runs, then verify
/// an entire readback, including the bytes outside the patch.
pub fn execute(
    worker: &Path,
    initial: &[u8; PAYLOAD_BYTES],
    fresh: &[u8; PAYLOAD_BYTES],
    runs: &[Range<usize>],
) -> io::Result<Completed> {
    let bad_ranges = || io::Error::new(io::ErrorKind::InvalidInput, "invalid GPU byte runs");
    if !(1..=8).contains(&runs.len()) {
        return Err(bad_ranges());
    }
    let mut args = Vec::with_capacity(runs.len());
    let mut data = initial.to_vec();
    let mut end = 0;
    for run in runs {
        if run.is_empty() || run.start < end || run.end > PAYLOAD_BYTES {
            return Err(bad_ranges());
        }
        args.push(format!("{}:{}", run.start, run.len()));
        data.extend_from_slice(&fresh[run.clone()]);
        end = run.end;
    }
    let patch_bytes = data.len() - PAYLOAD_BYTES;
    let reply = run_worker(worker, args, &data)?;
    let mut parts = reply.splitn(3, |&byte| byte == b'\n');
    if parts.next() != Some(b"VUMA-DIRTY-COPY/1".as_slice()) {
        return Err(invalid_reply());
    }
    let suffix = format!(" {PAYLOAD_BYTES} {patch_bytes} {} 2", runs.len());
    let debug_layer = match parts
        .next()
        .and_then(|line| line.strip_suffix(suffix.as_bytes()))
    {
        Some(b"0") => false,
        Some(b"1") => true,
        _ => return Err(invalid_reply()),
    };
    if parts.next() != Some(fresh.as_slice()) {
        return Err(invalid_reply());
    }
    Ok(Completed {
        debug_layer,
        patch_bytes,
        runs: runs.len(),
    })
}
