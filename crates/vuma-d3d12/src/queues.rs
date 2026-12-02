// SPDX-License-Identifier: MPL-2.0

use crate::run_worker;
use std::{
    io,
    path::Path,
    sync::{Mutex, TryLockError},
};
use vuma_core::workload::PAYLOAD_BYTES;

pub const MAX_JOBS: usize = 2;

#[derive(Default)]
pub struct Queue {
    active: Mutex<()>,
}

#[derive(Debug)]
pub struct Completed {
    pub debug_layer: bool,
    pub copy_fence: usize,
    pub compute_fence: usize,
    pub outputs: Vec<[u8; PAYLOAD_BYTES]>,
}

impl Queue {
    /// Admit at most one batch at a time and at most two jobs in each batch.
    /// The caller receives backpressure without launching another worker.
    pub fn try_submit(
        &self,
        worker: &Path,
        shader: &Path,
        inputs: &[[u8; PAYLOAD_BYTES]],
    ) -> io::Result<Completed> {
        let count = inputs.len();
        if !(1..=MAX_JOBS).contains(&count) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected one or two GPU jobs",
            ));
        }
        let _admission = match self.active.try_lock() {
            Ok(permit) => permit,
            Err(TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "GPU batch already in flight",
                ))
            }
            Err(TryLockError::Poisoned(_)) => {
                return Err(io::Error::other("GPU admission lock was poisoned"))
            }
        };
        let shader = shader.canonicalize()?;
        let count_arg = count.to_string();
        let data = inputs.as_flattened();
        let reply = run_worker(worker, [shader.as_os_str(), count_arg.as_ref()], data)?;
        decode(&reply, count)
    }
}

fn decode(reply: &[u8], jobs: usize) -> io::Result<Completed> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid GPU queue completion");
    let body = reply.strip_prefix(b"VUMA-QUEUES/1\n").ok_or_else(invalid)?;
    let cut = body.iter().position(|&b| b == b'\n').ok_or_else(invalid)?;
    let fields = std::str::from_utf8(&body[..cut]).map_err(|_| invalid())?;
    let numbers = fields
        .split_ascii_whitespace()
        .map(|value| value.parse::<usize>().map_err(|_| invalid()))
        .collect::<Result<Vec<_>, _>>()?;
    let [count, copy_fence, compute_fence, debug] = numbers.as_slice() else {
        return Err(invalid());
    };
    let bytes = &body[cut + 1..];
    if *count != jobs
        || *copy_fence != 2 * jobs
        || *compute_fence != jobs
        || *debug > 1
        || bytes.len() != jobs * PAYLOAD_BYTES
    {
        return Err(invalid());
    }
    let outputs = bytes.as_chunks::<PAYLOAD_BYTES>().0.to_vec();
    Ok(Completed {
        debug_layer: *debug == 1,
        copy_fence: *copy_fence,
        compute_fence: *compute_fence,
        outputs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_more_than_two_jobs_and_applies_backpressure_when_busy() {
        let queue = Queue::default();
        let path = Path::new("unused");
        let jobs = [[0; PAYLOAD_BYTES]; 3];
        assert_eq!(
            queue.try_submit(path, path, &jobs).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        let _active = queue.active.lock().unwrap();
        assert_eq!(
            queue.try_submit(path, path, &jobs[..2]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn rejects_readback_without_both_final_fences() {
        let mut reply = b"VUMA-QUEUES/1\n2 4 1 1\n".to_vec();
        reply.extend([0; 2 * PAYLOAD_BYTES]);
        assert_eq!(
            decode(&reply, 2).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let mut reply = b"VUMA-QUEUES/1\n2 4 2 1\n".to_vec();
        reply.extend([0; 2 * PAYLOAD_BYTES]);
        assert_eq!(decode(&reply, 2).unwrap().outputs.len(), 2);
    }
}
