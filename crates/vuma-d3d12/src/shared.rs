// SPDX-License-Identifier: MPL-2.0

use crate::{invalid_reply, run_worker};
use std::{io, path::Path};
use vuma_core::workload::PAYLOAD_BYTES;

pub struct SharedRead {
    pub debug_layer: bool,
    pub owner_fence: u64,
    pub read_fence: u64,
    pub bytes_verified: usize,
}

/// Read and verify a caller-owned shared D3D12 buffer on the same adapter.
///
/// The owner keeps the named resource and fence alive and makes the buffer
/// exclusively available in COMMON state until this call returns. The fence
/// value must be reached only after the owner's writes and transition to COMMON.
/// A timed-out owner fence prevents submission of the readback.
pub fn verify_shared_buffer(
    worker: &Path,
    resource: &str,
    fence: &str,
    ready: u64,
    expected: &[u8; PAYLOAD_BYTES],
) -> io::Result<SharedRead> {
    let valid_name =
        |name: &str| !name.is_empty() && name.encode_utf16().count() <= 240 && !name.contains('\0');
    if !valid_name(resource)
        || !valid_name(fence)
        || resource == fence
        || ready == 0
        || ready == u64::MAX
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid shared names or fence value",
        ));
    }
    let ready_arg = ready.to_string();
    let reply = run_worker(worker, [resource, fence, &ready_arg], &[])?;
    verify_reply(&reply, ready, expected)
}

fn verify_reply(
    reply: &[u8],
    ready: u64,
    expected: &[u8; PAYLOAD_BYTES],
) -> io::Result<SharedRead> {
    let mut fields = reply.splitn(3, |&byte| byte == b'\n');
    if fields.next() != Some(b"VUMA-SHARED-READ/1".as_slice()) {
        return Err(invalid_reply());
    }
    let header = fields.next().ok_or_else(invalid_reply)?;
    let bytes = fields.next().ok_or_else(invalid_reply)?;
    if header == b"not-ready" && bytes.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "shared owner fence did not complete",
        ));
    }
    let header = std::str::from_utf8(header).map_err(|_| invalid_reply())?;
    let fields: Vec<_> = header.split_ascii_whitespace().collect();
    let [debug, owner, "1"] = fields.as_slice() else {
        return Err(invalid_reply());
    };
    let debug_layer = match *debug {
        "0" => false,
        "1" => true,
        _ => return Err(invalid_reply()),
    };
    let owner_fence = owner.parse::<u64>().map_err(|_| invalid_reply())?;
    if owner_fence < ready || owner_fence == u64::MAX || bytes != expected {
        return Err(invalid_reply());
    }
    Ok(SharedRead {
        debug_layer,
        owner_fence,
        read_fence: 1,
        bytes_verified: bytes.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires two native processes and a D3D12 hardware adapter"]
    fn verifies_buffer_from_independent_d3d12_owner() {
        use crate::run_worker_conversation;
        use std::io::{BufRead, BufReader, Write};

        let owner = std::env::var_os("VUMA_SHARED_OWNER").expect("shared owner path");
        let worker = std::env::var_os("VUMA_SHARED_WORKER").expect("shared worker path");
        let require_debug = std::env::var_os("VUMA_REQUIRE_DEBUG_LAYER").is_some();
        run_worker_conversation(Path::new(&owner), std::iter::empty::<&str>(), |mut commands, output| {
            let mut reader = BufReader::new(output);
            let mut line = String::new();
            for (index, seed) in [13, 7].into_iter().enumerate() {
                line.clear();
                reader.read_line(&mut line)?;
                let fields: Vec<_> = line.split_ascii_whitespace().collect();
                let [resource, fence, ready] = fields.as_slice() else { return Err(invalid_reply()); };
                let ready = ready.parse::<u64>().map_err(|_| invalid_reply())?;
                assert_eq!(ready, index as u64 + 1);
                let bytes = std::array::from_fn(|i| ((i * seed + 19) % 251) as u8);
                if index == 0 {
                    let blocked = verify_shared_buffer(Path::new(&worker), resource, fence, ready + 1, &bytes);
                    assert!(matches!(blocked, Err(e) if e.kind() == io::ErrorKind::TimedOut));
                }
                let report = verify_shared_buffer(Path::new(&worker), resource, fence, ready, &bytes)?;
                assert_eq!((report.owner_fence, report.read_fence, report.bytes_verified), (ready, 1, PAYLOAD_BYTES));
                assert!(!require_debug || report.debug_layer);
                commands.write_all(b"V")?;
                commands.flush()?;
            }
            line.clear();
            reader.read_line(&mut line)?;
            match line.trim_end() {
                "owner-verified 1" => {}
                "owner-verified 0" if !require_debug => {}
                _ => return Err(invalid_reply()),
            }
            assert!(reader.fill_buf()?.is_empty());
            println!("shared D3D12 | owner_rounds=2 | bytes_verified=8192 | owner_timeout=verified | owner_reuse=verified");
            Ok(())
        }).unwrap();
    }

    #[test]
    fn rejects_missing_completion_and_changed_payload() {
        let expected = [17; PAYLOAD_BYTES];
        let mut reply = b"VUMA-SHARED-READ/1\n1 2 1\n".to_vec();
        reply.extend_from_slice(&expected);
        assert!(verify_reply(&reply, 3, &expected).is_err());
        let valid = verify_reply(&reply, 2, &expected).unwrap();
        assert_eq!((valid.owner_fence, valid.read_fence), (2, 1));
        *reply.last_mut().unwrap() ^= 1;
        assert!(verify_reply(&reply, 2, &expected).is_err());
        let timed = verify_reply(b"VUMA-SHARED-READ/1\nnot-ready\n", 2, &expected);
        assert!(matches!(timed, Err(e) if e.kind() == io::ErrorKind::TimedOut));
    }
}
