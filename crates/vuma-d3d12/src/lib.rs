// SPDX-License-Identifier: MPL-2.0

#![forbid(unsafe_code)]

use std::{
    ffi::OsStr,
    io::{self, Read, Write},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};
pub mod patch;
mod queue_session;
pub mod queues;
pub mod residency;
pub mod schedule;
pub mod shared;
pub mod sparse;
pub mod texture;
use vuma_core::workload::PAYLOAD_BYTES;

const WORKER_TIMEOUT: Duration = Duration::from_secs(45);
const MAX_REPLY: u64 = 32 * 1024;
const COMPLETION_VALUE: u64 = 1;

#[derive(Debug)]
pub struct Completed {
    pub adapter: String,
    pub debug_layer: bool,
    pub fence: u64,
    pub uploads: u64,
    pub upload_bytes: u64,
    pub readbacks: u64,
    pub readback_bytes: u64,
    pub dispatches: u64,
}

/// Run the two-dispatch buffer workload in an isolated hardware worker.
///
/// The caller supplies the exact worker and shader paths. The worker owns every
/// D3D12 object. A failed or timed-out worker supplies no completed data and is
/// never reused. The caller's staging bytes change only for a valid success reply.
pub fn execute(worker: &Path, shader: &Path, staging: &mut [u8]) -> io::Result<Completed> {
    if !cfg!(target_os = "windows") {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "D3D12 requires Windows",
        ));
    }
    if staging.len() != PAYLOAD_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a 4096-byte buffer",
        ));
    }

    let shader = shader.canonicalize()?;
    let reply = run_worker(worker, [shader.as_os_str()], staging)?;
    publish(&reply, staging)
}

fn run_worker(
    worker: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    data: &[u8],
) -> io::Result<Vec<u8>> {
    run_worker_with_reply_limit(worker, args, data, MAX_REPLY)
}

fn run_worker_with_reply_limit(
    worker: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    data: &[u8],
    reply_limit: u64,
) -> io::Result<Vec<u8>> {
    let mut child = spawn_worker(worker, args)?;
    let mut input = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    thread::scope(|scope| {
        let writer = scope.spawn(move || input.write_all(data));
        let reader = scope.spawn(move || read_pipe(stdout, reply_limit));
        let diagnostics = scope.spawn(move || read_pipe(stderr, MAX_REPLY));
        let status = wait_bounded(&mut child);
        if status.is_err() {
            let _ = child.kill();
            child.wait()?;
        }
        let write = writer.join().expect("pipe writer");
        let stdout = reader.join().expect("reply reader")?;
        let stderr = diagnostics.join().expect("diagnostics reader")?;
        check_worker_status(status?, &stderr)?;
        write?;
        Ok(stdout)
    })
}

fn spawn_worker(
    worker: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> io::Result<Child> {
    if !cfg!(target_os = "windows") {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "D3D12 requires Windows",
        ));
    }
    Command::new(worker.canonicalize()?)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
}

fn run_worker_conversation<T: Send>(
    worker: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    exchange: impl FnOnce(ChildStdin, ChildStdout) -> io::Result<T> + Send,
) -> io::Result<T> {
    run_worker_conversation_with_progress(worker, args, None, exchange)
}

fn run_worker_conversation_with_progress<T: Send>(
    worker: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    progress: Option<&AtomicU64>,
    exchange: impl FnOnce(ChildStdin, ChildStdout) -> io::Result<T> + Send,
) -> io::Result<T> {
    let mut child = spawn_worker(worker, args)?;
    let input = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    thread::scope(|scope| {
        let session = scope.spawn(move || exchange(input, stdout));
        let diagnostics = scope.spawn(move || read_pipe(stderr, MAX_REPLY));
        let status = wait_with_progress(&mut child, progress);
        if status.is_err() {
            let _ = child.kill();
            child.wait()?;
        }
        let result = session.join().expect("session exchange");
        let stderr = diagnostics.join().expect("diagnostics reader")?;
        check_worker_status(status?, &stderr)?;
        result
    })
}

fn check_worker_status(status: ExitStatus, stderr: &[u8]) -> io::Result<()> {
    if !status.success() {
        let message = String::from_utf8_lossy(stderr);
        return Err(io::Error::other(format!(
            "D3D12 worker failed ({status}): {}",
            message.trim()
        )));
    }
    Ok(())
}
fn read_pipe(reader: impl Read, limit: u64) -> io::Result<Vec<u8>> {
    let mut result = Vec::new();
    reader.take(limit + 1).read_to_end(&mut result)?;
    if result.len() as u64 > limit {
        return Err(invalid_reply());
    }
    Ok(result)
}

fn wait_bounded(child: &mut Child) -> io::Result<ExitStatus> {
    wait_with_progress(child, None)
}

fn wait_with_progress(child: &mut Child, progress: Option<&AtomicU64>) -> io::Result<ExitStatus> {
    let mut last_update = Instant::now();
    let mut observed = progress.map(|counter| counter.load(Ordering::Relaxed));
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        let current = progress.map(|counter| counter.load(Ordering::Relaxed));
        if current != observed {
            observed = current;
            last_update = Instant::now();
        }
        if last_update.elapsed() >= WORKER_TIMEOUT {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "D3D12 worker timed out",
            ));
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn invalid_reply() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid or incomplete D3D12 completion frame",
    )
}

fn publish(reply: &[u8], staging: &mut [u8]) -> io::Result<Completed> {
    let mut fields = reply.splitn(4, |&byte| byte == b'\n');
    if fields.next() != Some(b"VUMA-D3D12/1".as_slice()) {
        return Err(invalid_reply());
    }
    let adapter = std::str::from_utf8(fields.next().ok_or_else(invalid_reply)?)
        .map_err(|_| invalid_reply())?;
    if adapter.is_empty() || adapter.chars().any(char::is_control) {
        return Err(invalid_reply());
    }
    let telemetry = std::str::from_utf8(fields.next().ok_or_else(invalid_reply)?)
        .map_err(|_| invalid_reply())?;
    let values = telemetry
        .split_ascii_whitespace()
        .map(|field| field.parse::<u64>().map_err(|_| invalid_reply()))
        .collect::<Result<Vec<_>, _>>()?;
    let [debug, fence, uploads, upload_bytes, readbacks, readback_bytes, dispatches] =
        values.as_slice()
    else {
        return Err(invalid_reply());
    };
    let payload = fields.next().ok_or_else(invalid_reply)?;
    if *debug > 1
        || *fence != COMPLETION_VALUE
        || *uploads != 1
        || *readbacks != 1
        || *upload_bytes != PAYLOAD_BYTES as u64
        || *readback_bytes != PAYLOAD_BYTES as u64
        || *dispatches != 2
        || payload.len() != PAYLOAD_BYTES
        || staging.len() != PAYLOAD_BYTES
    {
        return Err(invalid_reply());
    }
    staging.copy_from_slice(payload);
    Ok(Completed {
        adapter: adapter.to_owned(),
        debug_layer: *debug == 1,
        fence: *fence,
        uploads: *uploads,
        upload_bytes: *upload_bytes,
        readbacks: *readbacks,
        readback_bytes: *readback_bytes,
        dispatches: *dispatches,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    fn frame(header: &str, payload: &[u8]) -> Vec<u8> {
        [header.as_bytes(), payload].concat()
    }

    #[test]
    fn completion_frame_carries_fence_counts_and_exact_raw_payload() {
        let payload = [0xff; PAYLOAD_BYTES];
        let stdout = frame("VUMA-D3D12/1\nGTX fixture\n1 1 1 4096 1 4096 2\n", &payload);
        let mut staging = [0; PAYLOAD_BYTES];
        let result = publish(&stdout, &mut staging).unwrap();
        assert_eq!(result.adapter, "GTX fixture");
        assert!(result.debug_layer);
        assert_eq!(result.fence, 1);
        assert_eq!(result.dispatches, 2);
        assert_eq!(result.upload_bytes, 4096);
        assert_eq!(result.readback_bytes, 4096);
        assert_eq!(staging, payload);
    }

    #[test]
    fn truncated_or_unconfirmed_frame_never_changes_staging() {
        let mut staging = [7; PAYLOAD_BYTES];
        for (header, len) in [
            (
                "VUMA-D3D12/1\nGTX fixture\n1 0 1 4096 1 4096 2\n",
                PAYLOAD_BYTES,
            ),
            (
                "VUMA-D3D12/1\nGTX fixture\n1 18446744073709551615 1 4096 1 4096 2\n",
                PAYLOAD_BYTES,
            ),
            (
                "VUMA-D3D12/1\nGTX fixture\n1 1 1 4096 1 4096 2\n",
                PAYLOAD_BYTES - 1,
            ),
            (
                "VUMA-D3D12/1\nGTX fixture\n1 1 1 4096 2 8192 2\n",
                PAYLOAD_BYTES,
            ),
        ] {
            let stdout = frame(header, &vec![0xff; len]);
            let error = publish(&stdout, &mut staging).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(staging, [7; PAYLOAD_BYTES]);
        }
    }
}
