// SPDX-License-Identifier: MPL-2.0

use crate::{
    invalid_reply,
    queues::{decode_timings, workload_plan, Completed, JobTiming, MAX_BATCHES, MAX_JOBS},
    wait_bounded, WORKER_TIMEOUT,
};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
        Mutex, MutexGuard, TryLockError,
    },
    thread::{self, JoinHandle},
};
use vuma_core::workload::PAYLOAD_BYTES;

type Batch = [[u8; PAYLOAD_BYTES]; MAX_JOBS];

enum Reply {
    Open(bool),
    Batch(BatchReply),
}

struct BatchReply {
    outputs: Vec<[u8; PAYLOAD_BYTES]>,
    timings: Option<Vec<JobTiming>>,
}

/// An isolated GPU worker that retains resources between separately supplied
/// batches. The session holds its queue's admission slot until it is dropped.
pub struct Session<'a> {
    worker: Connection,
    _admission: MutexGuard<'a, ()>,
}

impl<'a> Session<'a> {
    pub(crate) fn start(
        worker: &Path,
        shader: &Path,
        plan: &str,
        capture_timing: bool,
        admission: MutexGuard<'a, ()>,
    ) -> io::Result<Self> {
        Ok(Self {
            worker: Connection::start(worker, shader, plan, capture_timing)?,
            _admission: admission,
        })
    }

    /// Submit an independent batch and wait for both completion fences.
    pub fn submit(&mut self, batch: &Batch) -> io::Result<Completed> {
        self.worker.submit(batch)
    }

    /// Close the request stream and verify that the worker exited successfully.
    pub fn finish(self) -> io::Result<()> {
        self.worker.finish()
    }
}

/// Keep one initialized worker available across exclusive logical sessions.
/// A pool is tied to one executable and shader and holds at most one worker.
pub struct SessionPool {
    worker: PathBuf,
    shader: PathBuf,
    slot: Mutex<Slot>,
}

#[derive(Default)]
struct Slot {
    generation: u64,
    connection: Option<Connection>,
}

/// An exclusive lease of the pool's current worker. Releasing it leaves the
/// worker idle for another lease. A lease never resubmits a failed batch.
pub struct Lease<'a> {
    slot: MutexGuard<'a, Slot>,
}

impl SessionPool {
    pub fn new(worker: &Path, shader: &Path) -> io::Result<Self> {
        Ok(Self {
            worker: worker.canonicalize()?,
            shader: shader.canonicalize()?,
            slot: Mutex::default(),
        })
    }

    /// Open a session or return backpressure while another lease is active.
    pub fn try_lease(&self) -> io::Result<Lease<'_>> {
        let mut slot = self.lock()?;
        if let Some(worker) = slot.connection.as_mut() {
            if worker.input.is_none() || worker.child.try_wait()?.is_some() {
                slot.connection.take();
            } else if worker.completed == MAX_BATCHES {
                slot.connection
                    .take()
                    .expect("checked connection")
                    .finish()?;
            }
        }
        if slot.connection.is_none() {
            let generation = slot
                .generation
                .checked_add(1)
                .ok_or_else(|| io::Error::other("GPU worker generation counter exhausted"))?;
            let plan = workload_plan(MAX_JOBS)?;
            slot.connection = Some(Connection::start(&self.worker, &self.shader, &plan, false)?);
            slot.generation = generation;
        }
        Ok(Lease { slot })
    }

    /// Close the idle worker. An active lease returns backpressure.
    pub fn shutdown(&self) -> io::Result<()> {
        if let Some(connection) = self.lock()?.connection.take() {
            connection.finish()?;
        }
        Ok(())
    }

    fn lock(&self) -> io::Result<MutexGuard<'_, Slot>> {
        self.slot.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => {
                io::Error::new(io::ErrorKind::WouldBlock, "GPU session is already leased")
            }
            TryLockError::Poisoned(_) => io::Error::other("GPU session pool was poisoned"),
        })
    }
}

impl Lease<'_> {
    /// Identify the worker within this pool. Fence values restart after rotation.
    pub fn generation(&self) -> u64 {
        self.slot.generation
    }

    pub fn debug_layer(&self) -> bool {
        self.slot
            .connection
            .as_ref()
            .expect("lease owns a connection")
            .debug_layer
    }

    pub fn submit(&mut self, batch: &Batch) -> io::Result<Completed> {
        self.slot
            .connection
            .as_mut()
            .expect("lease owns a connection")
            .submit(batch)
    }
}

struct Connection {
    child: Child,
    input: Option<SyncSender<Batch>>,
    replies: Receiver<io::Result<Reply>>,
    pipes: Option<JoinHandle<()>>,
    debug_layer: bool,
    completed: usize,
}

impl Connection {
    fn start(worker: &Path, shader: &Path, plan: &str, capture_timing: bool) -> io::Result<Self> {
        if !cfg!(target_os = "windows") {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "D3D12 requires Windows",
            ));
        }
        let mut child = Command::new(worker.canonicalize()?)
            .arg(shader.canonicalize()?)
            .args([
                "2",
                plan,
                if capture_timing {
                    "--interactive-timed"
                } else {
                    "--interactive"
                },
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let (input, batches) = mpsc::sync_channel(1);
        let (results, replies) = mpsc::channel();
        let pipes = match thread::Builder::new()
            .name("vuma-queue-pipes".into())
            .spawn(move || {
                if let Err(error) = exchange(
                    stdin,
                    BufReader::new(stdout),
                    &batches,
                    &results,
                    capture_timing,
                ) {
                    let _ = results.send(Err(error));
                }
            }) {
            Ok(pipes) => pipes,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let mut session = Self {
            child,
            input: Some(input),
            replies,
            pipes: Some(pipes),
            debug_layer: false,
            completed: 0,
        };
        match receive(&session.replies)? {
            Reply::Open(debug) => session.debug_layer = debug,
            Reply::Batch(_) => return Err(invalid_reply()),
        }
        Ok(session)
    }

    // A failed exchange invalidates this connection and terminates the worker.
    fn submit(&mut self, batch: &Batch) -> io::Result<Completed> {
        if self.completed == MAX_BATCHES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "GPU session is full",
            ));
        }
        let Some(input) = &self.input else {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "GPU session is closed",
            ));
        };
        let response = input
            .try_send(*batch)
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "GPU worker stopped accepting batches",
                )
            })
            .and_then(|()| receive(&self.replies));
        let BatchReply { outputs, timings } = match response {
            Ok(Reply::Batch(reply)) => reply,
            result => {
                self.abort();
                return Err(result.err().unwrap_or_else(invalid_reply));
            }
        };
        self.completed += 1;
        Ok(Completed {
            debug_layer: self.debug_layer,
            copy_fence: self.completed * MAX_JOBS * 2,
            compute_fence: self.completed * MAX_JOBS,
            outputs,
            timings,
        })
    }

    fn finish(mut self) -> io::Result<()> {
        self.input.take();
        let exit = wait_bounded(&mut self.child)?;
        self.join_pipes()?;
        if exit.success() {
            Ok(())
        } else {
            Err(io::Error::other("GPU worker did not exit successfully"))
        }
    }

    fn abort(&mut self) {
        self.input.take();
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        let _ = self.join_pipes();
    }

    fn join_pipes(&mut self) -> io::Result<()> {
        if let Some(pipes) = self.pipes.take() {
            pipes
                .join()
                .map_err(|_| io::Error::other("GPU pipe thread panicked"))?;
        }
        Ok(())
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.abort();
    }
}

fn receive(replies: &Receiver<io::Result<Reply>>) -> io::Result<Reply> {
    replies
        .recv_timeout(WORKER_TIMEOUT)
        .map_err(|error| match error {
            RecvTimeoutError::Timeout => {
                io::Error::new(io::ErrorKind::TimedOut, "GPU session timed out")
            }
            RecvTimeoutError::Disconnected => {
                io::Error::new(io::ErrorKind::BrokenPipe, "GPU session worker disconnected")
            }
        })?
}

fn exchange(
    mut input: impl Write,
    mut output: impl BufRead,
    batches: &Receiver<Batch>,
    replies: &mpsc::Sender<io::Result<Reply>>,
    capture_timing: bool,
) -> io::Result<()> {
    let debug = match read_header(&mut output)?.as_slice() {
        b"VUMA-QUEUE-OPEN/1 1\n" => true,
        b"VUMA-QUEUE-OPEN/1 0\n" => false,
        _ => return Err(invalid_reply()),
    };
    if replies.send(Ok(Reply::Open(debug))).is_err() {
        return Ok(());
    }
    for (index, batch) in batches.iter().enumerate() {
        input.write_all(batch.as_flattened())?;
        let sequence = index + 1;
        let reply = read_batch(&mut output, sequence, capture_timing)?;
        if replies.send(Ok(Reply::Batch(reply))).is_err() {
            break;
        }
    }
    Ok(())
}

fn read_header(mut reader: impl BufRead) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    reader.by_ref().take(512).read_until(b'\n', &mut line)?;
    Ok(line)
}

fn read_batch(
    mut reader: impl BufRead,
    sequence: usize,
    capture_timing: bool,
) -> io::Result<BatchReply> {
    let copy = sequence * MAX_JOBS * 2;
    let compute = sequence * MAX_JOBS;
    let header = format!("VUMA-QUEUE-REPLY/1 {sequence} {copy} {compute}\n");
    if read_header(&mut reader)? != header.as_bytes() {
        return Err(invalid_reply());
    }
    let timings = if capture_timing {
        let line = read_header(&mut reader)?;
        let text = line.strip_suffix(b"\n").ok_or_else(invalid_reply)?;
        decode_timings(text, MAX_JOBS).ok_or_else(invalid_reply)?
    } else {
        None
    };
    let mut outputs = vec![[0; PAYLOAD_BYTES]; MAX_JOBS];
    reader.read_exact(outputs.as_flattened_mut())?;
    Ok(BatchReply { outputs, timings })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timed_batches_allow_unavailable_timestamps_but_require_the_timing_line() {
        let header = b"VUMA-QUEUE-REPLY/1 1 4 2\n";
        let mut frame = header.to_vec();
        frame.extend([0; MAX_JOBS * PAYLOAD_BYTES]);
        assert!(read_batch(frame.as_slice(), 1, true).is_err());
        let index = header.len();
        frame.splice(index..index, b"unavailable\n".iter().copied());
        assert!(read_batch(frame.as_slice(), 1, true)
            .unwrap()
            .timings
            .is_none());
    }

    #[test]
    fn rejects_stale_receipts_and_partial_batches() {
        let mut frame = b"VUMA-QUEUE-REPLY/1 2 8 4\n".to_vec();
        frame.extend([8; MAX_JOBS * PAYLOAD_BYTES - 1]);
        assert!(read_batch(frame.as_slice(), 1, false).is_err());
        assert!(read_batch(frame.as_slice(), 2, false).is_err());
        frame.push(8);
        assert_eq!(
            read_batch(frame.as_slice(), 2, false).unwrap().outputs,
            vec![[8; PAYLOAD_BYTES]; MAX_JOBS]
        );
    }
}
