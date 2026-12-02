// SPDX-License-Identifier: MPL-2.0

use crate::run_worker;
use std::{io, path::Path};
use vuma_core::{workload::PAYLOAD_BYTES, PAGE_SIZE};

const VIRTUAL_TILES: u32 = 4;
const POOL_TILES: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Reserved,
    Committed,
}

/// Virtual tile offsets selected by the Rust caller for two resources.
pub struct Layout {
    pub first_a: u32,
    pub live_b: u32,
    pub remapped_a: u32,
}

#[derive(Debug)]
pub struct Completed {
    pub adapter: String,
    pub debug_layer: bool,
    pub mode: Mode,
    pub allocated_bytes: u64,
    pub fences: [u64; 2],
    pub mapping_calls: u64,
    pub outputs: [[u8; PAYLOAD_BYTES]; 4],
}

/// Run two ordered stages across two live buffers. Slot zero retires at the
/// first fence. The worker must confirm that fence before remapping it.
pub fn execute(
    worker: &Path,
    layout: Layout,
    force_committed: bool,
    inputs: [&[u8; PAYLOAD_BYTES]; 3],
) -> io::Result<Completed> {
    if !cfg!(target_os = "windows") {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "D3D12 requires Windows",
        ));
    }
    if [layout.first_a, layout.live_b, layout.remapped_a]
        .into_iter()
        .any(|tile| tile >= VIRTUAL_TILES)
        || layout.first_a == layout.remapped_a
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid sparse tile layout",
        ));
    }

    let args = [
        if force_committed {
            "--committed"
        } else {
            "--auto"
        }
        .to_owned(),
        layout.first_a.to_string(),
        layout.live_b.to_string(),
        layout.remapped_a.to_string(),
    ];
    let raw = inputs
        .into_iter()
        .flat_map(|bytes| bytes.iter().copied())
        .collect::<Vec<_>>();
    let reply = run_worker(worker, &args, &raw)?;
    let result = parse(&reply)?;
    if force_committed && result.mode != Mode::Committed {
        return Err(invalid());
    }
    Ok(result)
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid sparse completion")
}

fn parse(reply: &[u8]) -> io::Result<Completed> {
    let mut fields = reply.splitn(4, |&byte| byte == b'\n');
    if fields.next() != Some(b"VUMA-SPARSE/1".as_slice()) {
        return Err(invalid());
    }
    let adapter = std::str::from_utf8(fields.next().ok_or_else(invalid)?).map_err(|_| invalid())?;
    if adapter.is_empty() || adapter.chars().any(char::is_control) {
        return Err(invalid());
    }
    let line = std::str::from_utf8(fields.next().ok_or_else(invalid)?).map_err(|_| invalid())?;
    let parts: Vec<_> = line.split_ascii_whitespace().collect();
    let [mode, debug, first, second, maps, allocated] = parts.as_slice() else {
        return Err(invalid());
    };
    let (mode, expected_maps, expected_bytes) = match *mode {
        "reserved" => (Mode::Reserved, 4, u64::from(POOL_TILES) * PAGE_SIZE as u64),
        "committed" => (
            Mode::Committed,
            0,
            2 * u64::from(VIRTUAL_TILES) * PAGE_SIZE as u64,
        ),
        _ => return Err(invalid()),
    };
    let debug_layer = match *debug {
        "0" => false,
        "1" => true,
        _ => return Err(invalid()),
    };
    let number = |value: &str| value.parse::<u64>().map_err(|_| invalid());
    let fences = [number(first)?, number(second)?];
    let mapping_calls = number(maps)?;
    let allocated_bytes = number(allocated)?;
    if fences != [1, 2] || mapping_calls != expected_maps || allocated_bytes != expected_bytes {
        return Err(invalid());
    }
    let payload: &[u8; 4 * PAYLOAD_BYTES] = fields
        .next()
        .ok_or_else(invalid)?
        .try_into()
        .map_err(|_| invalid())?;
    let outputs = std::array::from_fn(|i| {
        let start = i * PAYLOAD_BYTES;
        payload[start..start + PAYLOAD_BYTES]
            .try_into()
            .expect("checked chunk size")
    });
    Ok(Completed {
        adapter: adapter.to_owned(),
        debug_layer,
        mode,
        allocated_bytes,
        fences,
        mapping_calls,
        outputs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_retirement_before_the_first_fence_and_incomplete_output() {
        for (fence, len) in [(0, 4 * PAYLOAD_BYTES), (1, 4 * PAYLOAD_BYTES - 1)] {
            let mut frame =
                format!("VUMA-SPARSE/1\nfixture\nreserved 1 {fence} 2 4 131072\n").into_bytes();
            frame.resize(frame.len() + len, 0);
            assert_eq!(
                parse(&frame).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }
}
