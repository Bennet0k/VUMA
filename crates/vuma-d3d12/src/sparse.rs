// SPDX-License-Identifier: MPL-2.0

use crate::{run_worker, run_worker_with_reply_limit};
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

const SESSION_RESOURCES: u8 = 3;
const MAX_STAGES: usize = 16;

pub struct TileAccess<'a> {
    pub resource: u8,
    pub tile: u8,
    pub upload: Option<&'a [u8; PAYLOAD_BYTES]>,
}

pub struct Session {
    pub adapter: String,
    pub debug_layer: bool,
    pub mode: Mode,
    pub completed_fence: usize,
    pub allocated_bytes: u64,
    pub mapping_calls: usize,
    pub verified_bytes: usize,
    pub stages: Vec<StageReceipt>,
}

pub struct StageReceipt {
    pub fence: usize,
    pub mapping_calls: usize,
}

/// Run a bounded session with two backing slots and up to three live buffers.
/// Each stage uses both slots. A new mapping requires an upload, and a retained
/// mapping must read back the bytes from its most recent upload.
pub fn execute_session(
    worker: &Path,
    stages: &[[TileAccess<'_>; 2]],
    force_committed: bool,
) -> io::Result<Session> {
    let EncodedSession {
        plan,
        data,
        expected,
        mappings,
    } = encode_session(stages)?;
    let args = [
        if force_committed {
            "--committed"
        } else {
            "--auto"
        },
        &plan,
    ];
    let reply = run_worker_with_reply_limit(worker, args, &data, expected.len() as u64 + 1024)?;
    let mut fields = reply.splitn(4 + stages.len(), |&byte| byte == b'\n');
    if fields.next() != Some(b"VUMA-SPARSE-SESSION/2".as_slice()) {
        return Err(invalid());
    }
    let adapter = std::str::from_utf8(fields.next().ok_or_else(invalid)?).map_err(|_| invalid())?;
    if adapter.is_empty() || adapter.chars().any(char::is_control) {
        return Err(invalid());
    }
    let line = std::str::from_utf8(fields.next().ok_or_else(invalid)?).map_err(|_| invalid())?;
    let parts: Vec<_> = line.split_ascii_whitespace().collect();
    let [mode, debug, fence, maps, allocated] = parts.as_slice() else {
        return Err(invalid());
    };
    let (mode, tiles, expected_maps) = match *mode {
        "reserved" if !force_committed => (Mode::Reserved, POOL_TILES, mappings.iter().sum()),
        "committed" => (
            Mode::Committed,
            u32::from(SESSION_RESOURCES) * VIRTUAL_TILES,
            0,
        ),
        _ => return Err(invalid()),
    };
    let debug_layer = match *debug {
        "0" => false,
        "1" => true,
        _ => return Err(invalid()),
    };
    let allocated_bytes = u64::from(tiles) * PAGE_SIZE as u64;
    let completed_fence = stages.len();
    if fence.parse::<usize>().ok() != Some(completed_fence)
        || maps.parse::<usize>().ok() != Some(expected_maps)
        || allocated.parse::<u64>().ok() != Some(allocated_bytes)
    {
        return Err(invalid());
    }
    let mut receipts = Vec::with_capacity(mappings.len());
    for (index, planned) in mappings.into_iter().enumerate() {
        let fence = index + 1;
        let mapping_calls = if mode == Mode::Reserved { planned } else { 0 };
        let receipt = format!("{fence} {mapping_calls}");
        if fields.next() != Some(receipt.as_bytes()) {
            return Err(invalid());
        }
        receipts.push(StageReceipt {
            fence,
            mapping_calls,
        });
    }
    if fields.next() != Some(expected.as_slice()) {
        return Err(invalid());
    }
    Ok(Session {
        adapter: adapter.to_owned(),
        debug_layer,
        mode,
        allocated_bytes,
        completed_fence,
        mapping_calls: expected_maps,
        verified_bytes: expected.len(),
        stages: receipts,
    })
}

struct EncodedSession {
    plan: String,
    data: Vec<u8>,
    expected: Vec<u8>,
    mappings: Vec<usize>,
}

fn encode_session(stages: &[[TileAccess<'_>; 2]]) -> io::Result<EncodedSession> {
    let invalid_plan = || io::Error::new(io::ErrorKind::InvalidInput, "invalid sparse stage");
    if !(2..=MAX_STAGES).contains(&stages.len()) {
        return Err(invalid_plan());
    }
    let mut plan = String::new();
    let mut data = Vec::new();
    let mut expected = Vec::new();
    let mut mappings = Vec::with_capacity(stages.len());
    let mut owners = [None; 2];
    let zeros = [0; PAYLOAD_BYTES];
    for stage in stages {
        let mut mapping_calls = 0;
        if stage[0].resource == stage[1].resource {
            return Err(invalid_plan());
        }
        for (access, owner) in stage.iter().zip(&mut owners) {
            let location = (access.resource, access.tile);
            if access.resource >= SESSION_RESOURCES || u32::from(access.tile) >= VIRTUAL_TILES {
                return Err(invalid_plan());
            }
            let retained = owner.is_some_and(|(previous, _)| previous == location);
            match (access.upload, retained) {
                (Some(bytes), false) => {
                    mapping_calls += 1 + usize::from(owner.is_some());
                    *owner = Some((location, bytes));
                    data.extend_from_slice(bytes);
                }
                (None, true) => data.extend_from_slice(&zeros),
                _ => return Err(invalid_plan()),
            }
            expected.extend_from_slice(owner.expect("stage assigns both slots").1);
            plan.extend([
                char::from(b'0' + access.resource),
                char::from(b'0' + access.tile),
                if access.upload.is_some() { '1' } else { '0' },
            ]);
        }
        mappings.push(mapping_calls);
    }
    Ok(EncodedSession {
        plan,
        data,
        expected,
        mappings,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_reads_without_a_retained_mapping() {
        let bytes = [17; PAYLOAD_BYTES];
        let access = |resource, tile, upload| TileAccess {
            resource,
            tile,
            upload,
        };
        let invalid = [
            [access(0, 0, Some(&bytes)), access(1, 0, Some(&bytes))],
            [access(2, 0, None), access(1, 0, None)],
        ];
        assert!(encode_session(&invalid).is_err());
    }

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
