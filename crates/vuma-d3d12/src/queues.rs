// SPDX-License-Identifier: MPL-2.0

pub use crate::queue_session::{Lease, Session, SessionPool};
use crate::schedule::{self, Engine, Node};
use crate::{run_worker, run_worker_with_reply_limit};
use std::{
    io,
    path::Path,
    sync::{Mutex, MutexGuard, TryLockError},
};
use vuma_core::workload::PAYLOAD_BYTES;

pub const MAX_JOBS: usize = 2;
pub const MAX_BATCHES: usize = 32;
pub const MAX_BLOCKS: usize = 2048;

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
    pub timings: Option<Vec<JobTiming>>,
}

#[derive(Debug)]
pub struct WideCompleted {
    pub debug_layer: bool,
    pub timings: Option<Vec<JobTiming>>,
    pub outputs: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interval {
    pub begin_ns: i64,
    pub end_ns: i64,
}

impl Interval {
    pub fn overlap_ns(self, other: Self) -> u64 {
        self.end_ns
            .min(other.end_ns)
            .saturating_sub(self.begin_ns.max(other.begin_ns))
            .max(0) as u64
    }
}

#[derive(Debug)]
pub struct JobTiming {
    pub upload: Interval,
    pub compute: Interval,
    pub readback: Interval,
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
        let _admission = self.admit()?;
        let shader = shader.canonicalize()?;
        let count_arg = count.to_string();
        let plan_arg = workload_plan(count)?;
        let data = inputs.as_flattened();
        let reply = run_worker(
            worker,
            [shader.as_os_str(), count_arg.as_ref(), plan_arg.as_ref()],
            data,
        )?;
        decode(&reply, count)
    }

    /// Reuse native queues, resources and command allocators over
    /// sequential batches. One session occupies the same admission slot as a batch.
    pub fn try_submit_session(
        &self,
        worker: &Path,
        shader: &Path,
        inputs: &[[[u8; PAYLOAD_BYTES]; MAX_JOBS]],
    ) -> io::Result<Completed> {
        let batches = inputs.len();
        if !(2..=MAX_BATCHES).contains(&batches) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected 2 to 32 GPU batches",
            ));
        }
        let _admission = self.admit()?;
        let shader = shader.canonicalize()?;
        let plan = workload_plan(MAX_JOBS)?;
        let batch_arg = batches.to_string();
        let args = [
            shader.as_os_str(),
            "2".as_ref(),
            plan.as_ref(),
            batch_arg.as_ref(),
        ];
        let data = inputs.as_flattened().as_flattened();
        let reply = run_worker_with_reply_limit(worker, args, data, data.len() as u64 + 64)?;
        decode_session(&reply, batches)
    }

    /// Submit two larger buffers built from independent 4 KiB blocks.
    pub fn try_submit_wide(
        &self,
        worker: &Path,
        shader: &Path,
        blocks: usize,
        inputs: &[u8],
    ) -> io::Result<WideCompleted> {
        self.submit_wide(worker, shader, blocks, inputs, false)
    }

    /// Enqueue both paths behind a common start fence before releasing the batch.
    pub fn try_submit_wide_prequeued(
        &self,
        worker: &Path,
        shader: &Path,
        blocks: usize,
        inputs: &[u8],
    ) -> io::Result<WideCompleted> {
        self.submit_wide(worker, shader, blocks, inputs, true)
    }

    fn submit_wide(
        &self,
        worker: &Path,
        shader: &Path,
        blocks: usize,
        inputs: &[u8],
        common_start: bool,
    ) -> io::Result<WideCompleted> {
        if !(2..=MAX_BLOCKS).contains(&blocks) || inputs.len() != 2 * blocks * PAYLOAD_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid wide batch size",
            ));
        }
        let _admission = self.admit()?;
        let shader = shader.canonicalize()?;
        let plan = workload_plan(2)?;
        let size = if common_start {
            format!("--wide-start={blocks}")
        } else {
            format!("--wide={blocks}")
        };
        let args = [
            shader.as_os_str(),
            "2".as_ref(),
            plan.as_ref(),
            size.as_ref(),
        ];
        let response =
            run_worker_with_reply_limit(worker, args, inputs, inputs.len() as u64 + 1024)?;
        let receipt = decode_receipt(&response, 2, inputs.len())?;
        Ok(WideCompleted {
            debug_layer: receipt.debug_layer,
            timings: receipt.timings,
            outputs: receipt.payload.to_vec(),
        })
    }

    /// Open a session for separately submitted batches using the same native resources.
    pub fn try_open(&self, worker: &Path, shader: &Path) -> io::Result<Session<'_>> {
        self.open(worker, shader, false)
    }

    /// Open a session that captures calibrated per-batch queue timings when supported.
    pub fn try_open_timed(&self, worker: &Path, shader: &Path) -> io::Result<Session<'_>> {
        self.open(worker, shader, true)
    }

    fn open(&self, worker: &Path, shader: &Path, capture_timing: bool) -> io::Result<Session<'_>> {
        let admission = self.admit()?;
        Session::start(
            worker,
            shader,
            &workload_plan(MAX_JOBS)?,
            capture_timing,
            admission,
        )
    }

    fn admit(&self) -> io::Result<MutexGuard<'_, ()>> {
        self.active.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => {
                io::Error::new(io::ErrorKind::WouldBlock, "GPU batch already in flight")
            }
            TryLockError::Poisoned(_) => io::Error::other("GPU admission lock was poisoned"),
        })
    }
}

fn decode_session(reply: &[u8], batches: usize) -> io::Result<Completed> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid GPU session completion");
    let body = reply
        .strip_prefix(b"VUMA-SESSION/1\n")
        .ok_or_else(invalid)?;
    let split = body.iter().position(|&b| b == b'\n').ok_or_else(invalid)?;
    let jobs = batches * MAX_JOBS;
    let copy_fence = jobs * 2;
    let header = format!("{batches} {MAX_JOBS} {copy_fence} {jobs} ");
    let debug_layer = match body[..split].strip_prefix(header.as_bytes()) {
        Some(b"1") => true,
        Some(b"0") => false,
        _ => return Err(invalid()),
    };
    let bytes = &body[split + 1..];
    if bytes.len() != jobs * PAYLOAD_BYTES {
        return Err(invalid());
    }
    Ok(Completed {
        debug_layer,
        copy_fence,
        compute_fence: jobs,
        outputs: bytes.as_chunks::<PAYLOAD_BYTES>().0.to_vec(),
        timings: None,
    })
}

pub(crate) fn workload_plan(count: usize) -> io::Result<String> {
    // Node order admits the next upload before any readback. The worker ABI
    // encodes stages as 3*job + {upload, compute, readback}.
    let mut nodes = Vec::new();
    let mut stage_ids = Vec::new();
    for job in 0..count {
        nodes.push(Node {
            engine: Engine::Copy,
            after: vec![],
        });
        nodes.push(Node {
            engine: Engine::Compute,
            after: vec![2 * job],
        });
        stage_ids.extend([3 * job, 3 * job + 1]);
    }
    for job in 0..count {
        nodes.push(Node {
            engine: Engine::Copy,
            after: vec![2 * job + 1],
        });
        stage_ids.push(3 * job + 2);
    }
    let plan = schedule::plan(&nodes)
        .map_err(|error| io::Error::other(format!("invalid GPU dependency graph: {error:?}")))?;
    let mut encoded = String::new();
    for step in plan {
        use std::fmt::Write;
        write!(
            &mut encoded,
            "{}{}{}",
            stage_ids[step.node], step.signal, step.wait_other
        )
        .expect("write to string");
    }
    Ok(encoded)
}

fn decode(reply: &[u8], jobs: usize) -> io::Result<Completed> {
    let receipt = decode_receipt(reply, jobs, jobs * PAYLOAD_BYTES)?;
    Ok(Completed {
        debug_layer: receipt.debug_layer,
        copy_fence: jobs * 2,
        compute_fence: jobs,
        outputs: receipt.payload.as_chunks::<PAYLOAD_BYTES>().0.to_vec(),
        timings: receipt.timings,
    })
}

struct Receipt<'a> {
    debug_layer: bool,
    timings: Option<Vec<JobTiming>>,
    payload: &'a [u8],
}

fn decode_receipt(reply: &[u8], jobs: usize, payload_bytes: usize) -> io::Result<Receipt<'_>> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid GPU queue completion");
    let (body, has_trace) = if let Some(body) = reply.strip_prefix(b"VUMA-QUEUES/2\n") {
        (body, true)
    } else {
        (
            reply.strip_prefix(b"VUMA-QUEUES/1\n").ok_or_else(invalid)?,
            false,
        )
    };
    let cut = body.iter().position(|&b| b == b'\n').ok_or_else(invalid)?;
    let fields = std::str::from_utf8(&body[..cut]).map_err(|_| invalid())?;
    let numbers = fields
        .split_ascii_whitespace()
        .map(|value| value.parse::<usize>().map_err(|_| invalid()))
        .collect::<Result<Vec<_>, _>>()?;
    let [count, copy_fence, compute_fence, debug] = numbers.as_slice() else {
        return Err(invalid());
    };
    let mut bytes = &body[cut + 1..];
    let mut timings = None;
    if has_trace {
        let cut = bytes.iter().position(|&b| b == b'\n').ok_or_else(invalid)?;
        timings = decode_timings(&bytes[..cut], jobs).ok_or_else(invalid)?;
        bytes = &bytes[cut + 1..];
    }
    if *count != jobs
        || *copy_fence != 2 * jobs
        || *compute_fence != jobs
        || *debug > 1
        || bytes.len() != payload_bytes
    {
        return Err(invalid());
    }
    Ok(Receipt {
        debug_layer: *debug == 1,
        timings,
        payload: bytes,
    })
}

pub(crate) fn decode_timings(bytes: &[u8], jobs: usize) -> Option<Option<Vec<JobTiming>>> {
    if bytes == b"unavailable" {
        return Some(None);
    }
    let ticks = std::str::from_utf8(bytes.strip_prefix(b"timed ")?)
        .ok()?
        .split_ascii_whitespace()
        .map(|field| field.parse::<i64>().ok())
        .collect::<Option<Vec<_>>>()?;
    if ticks.len() != 6 * jobs {
        return None;
    }
    let interval = |begin_ns, end_ns| (end_ns >= begin_ns).then_some(Interval { begin_ns, end_ns });
    ticks
        .as_chunks::<6>()
        .0
        .iter()
        .map(|&[a, b, c, d, e, f]| {
            Some(JobTiming {
                upload: interval(a, b)?,
                compute: interval(c, d)?,
                readback: interval(e, f)?,
            })
        })
        .collect::<Option<Vec<_>>>()
        .map(Some)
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

    #[test]
    fn decodes_calibrated_intervals_and_checks_intersection() {
        let jobs = decode_timings(b"timed 0 2 4 8 10 11 3 6 8 10 11 12", 2)
            .unwrap()
            .unwrap();
        assert_eq!(jobs[0].compute.overlap_ns(jobs[1].upload), 2);
        assert_eq!(jobs[0].upload.overlap_ns(jobs[1].readback), 0);
        assert!(decode_timings(b"timed 0 2 4 3 10 11", 1).is_none());
        assert!(decode_timings(b"unavailable", 2).unwrap().is_none());
    }

    #[test]
    fn encodes_order_and_fences_for_the_native_queue_worker() {
        assert_eq!(workload_plan(2).unwrap(), "010111320422231542");
    }

    #[test]
    fn session_requires_accumulated_fences_and_all_four_payloads() {
        let mut frame = b"VUMA-SESSION/1\n2 2 8 4 1\n".to_vec();
        frame.extend([42; 4 * PAYLOAD_BYTES - 1]);
        assert!(decode_session(&frame, 2).is_err());
        frame.push(42);
        assert_eq!(
            decode_session(&frame, 2).unwrap().outputs,
            vec![[42; PAYLOAD_BYTES]; 4]
        );
        let mut stale = b"VUMA-SESSION/1\n2 2 4 2 1\n".to_vec();
        stale.extend([0; 4 * PAYLOAD_BYTES]);
        assert!(decode_session(&stale, 2).is_err());
    }
}
