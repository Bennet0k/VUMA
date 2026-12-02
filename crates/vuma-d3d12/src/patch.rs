// SPDX-License-Identifier: MPL-2.0

use crate::{invalid_reply, run_worker, run_worker_conversation};
use std::{
    io::{self, BufRead, BufReader, Write},
    ops::Range,
    path::Path,
};
use vuma_core::workload::PAYLOAD_BYTES;

pub struct Completed {
    pub debug_layer: bool,
    pub patch_bytes: usize,
    pub runs: usize,
    pub fence: usize,
}

/// Initialize a native buffer, apply only the supplied byte runs, then verify
/// an entire readback, including the bytes outside the patch.
pub fn execute(
    worker: &Path,
    initial: &[u8; PAYLOAD_BYTES],
    fresh: &[u8; PAYLOAD_BYTES],
    runs: &[Range<usize>],
) -> io::Result<Completed> {
    let (args, patch) = encode(fresh, runs)?;
    let patch_bytes = patch.len();
    let data = [initial.as_slice(), &patch].concat();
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
        fence: 2,
    })
}

pub(crate) fn encode(
    fresh: &[u8; PAYLOAD_BYTES],
    runs: &[Range<usize>],
) -> io::Result<(Vec<String>, Vec<u8>)> {
    let bad_ranges = || io::Error::new(io::ErrorKind::InvalidInput, "invalid GPU byte runs");
    if !(1..=8).contains(&runs.len()) {
        return Err(bad_ranges());
    }
    let mut args = Vec::with_capacity(runs.len());
    let mut data = Vec::new();
    let mut end = 0;
    for run in runs {
        if run.is_empty() || run.start < end || run.end > PAYLOAD_BYTES {
            return Err(bad_ranges());
        }
        args.push(format!("{}:{}", run.start, run.len()));
        data.extend_from_slice(&fresh[run.clone()]);
        end = run.end;
    }
    Ok((args, data))
}

const MAX_PATCHES: usize = 32;

/// A native buffer seeded once and patched at most 32 times. If the worker
/// fails, a new session must seed a fresh buffer from the last verified bytes.
pub struct Session<'a> {
    input: &'a mut dyn Write,
    output: &'a mut dyn BufRead,
    debug_layer: bool,
    completed: usize,
    failed: bool,
}

/// Run a bounded series of patches against the same native allocation.
pub fn run_session<T: Send>(
    worker: &Path,
    initial: &[u8; PAYLOAD_BYTES],
    operation: impl FnOnce(&mut Session<'_>) -> io::Result<T> + Send,
) -> io::Result<T> {
    run_worker_conversation(worker, ["--session"], |mut input, output| {
        let mut output = BufReader::new(output);
        input.write_all(initial)?;
        let debug_layer = match read_line(&mut output)?.as_slice() {
            b"VUMA-DIRTY-SESSION/1 0 1" => false,
            b"VUMA-DIRTY-SESSION/1 1 1" => true,
            _ => return Err(invalid_reply()),
        };
        let mut session = Session {
            input: &mut input,
            output: &mut output,
            debug_layer,
            completed: 1,
            failed: false,
        };
        let result = operation(&mut session)?;
        if session.failed {
            return Err(invalid_reply());
        }
        drop(input);
        if !output.fill_buf()?.is_empty() {
            return Err(invalid_reply());
        }
        Ok(result)
    })
}

impl Session<'_> {
    pub fn patch(
        &mut self,
        fresh: &[u8; PAYLOAD_BYTES],
        runs: &[Range<usize>],
    ) -> io::Result<Completed> {
        if self.failed {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "dirty-copy session is invalid",
            ));
        }
        if self.completed > MAX_PATCHES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "dirty-copy session is full",
            ));
        }
        let (args, data) = encode(fresh, runs)?;
        let fence = self.completed + 1;
        self.failed = true;
        writeln!(self.input, "{}", args.join(" "))?;
        self.input.write_all(&data)?;
        let receipt = format!("VUMA-DIRTY-STEP/1 {} {} {fence}", data.len(), runs.len());
        if read_line(&mut self.output)? != receipt.as_bytes() {
            return Err(invalid_reply());
        }
        let mut bytes = [0; PAYLOAD_BYTES];
        self.output.read_exact(&mut bytes)?;
        if &bytes != fresh {
            return Err(invalid_reply());
        }
        self.completed = fence;
        self.failed = false;
        Ok(Completed {
            debug_layer: self.debug_layer,
            patch_bytes: data.len(),
            runs: runs.len(),
            fence,
        })
    }
}

fn read_line(output: impl BufRead) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    output.take(128).read_until(b'\n', &mut line)?;
    if line.pop() != Some(b'\n') {
        return Err(invalid_reply());
    }
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_receipt_invalidates_an_active_patch_session() {
        let mut input = Vec::new();
        let mut output = b"VUMA-DIRTY-STEP/1 8 1 2\n".as_slice();
        let mut session = Session {
            input: &mut input,
            output: &mut output,
            debug_layer: true,
            completed: 2,
            failed: false,
        };
        let range = 0..8;
        let runs = std::slice::from_ref(&range);
        assert!(session.patch(&[0; PAYLOAD_BYTES], runs).is_err());
        let error = session.patch(&[0; PAYLOAD_BYTES], runs).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    }
}
