// SPDX-License-Identifier: MPL-2.0

use crate::{run_worker, run_worker_conversation, run_worker_with_reply_limit};
use std::{
    io::{self, BufRead, BufReader, Write},
    path::Path,
};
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
const MAX_POOL_ITEMS: u8 = 8;

#[derive(Clone, Copy)]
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

type Location = (u8, u8);

struct StageCommand {
    text: String,
    locations: Vec<Location>,
    mappings: usize,
}

fn encode_stage(
    stage: &[TileAccess<'_>],
    owners: &[Option<Location>],
    resources: u8,
) -> io::Result<StageCommand> {
    let invalid_plan = || io::Error::new(io::ErrorKind::InvalidInput, "invalid sparse stage");
    if stage.is_empty() || stage.len() != owners.len() {
        return Err(invalid_plan());
    }
    let mut locations = Vec::with_capacity(stage.len());
    let mut text = String::new();
    let mut mappings = 0;
    for (access, owner) in stage.iter().zip(owners) {
        let location = (access.resource, access.tile);
        if access.resource >= resources
            || u32::from(access.tile) >= VIRTUAL_TILES
            || locations.contains(&location)
        {
            return Err(invalid_plan());
        }
        if *owner != Some(location) {
            if access.upload.is_none() {
                return Err(invalid_plan());
            }
            mappings += 1 + usize::from(owner.is_some());
        }
        locations.push(location);
        text.extend([
            char::from(b'0' + access.resource),
            char::from(b'0' + access.tile),
            if access.upload.is_some() { '1' } else { '0' },
        ]);
    }
    Ok(StageCommand {
        text,
        locations,
        mappings,
    })
}

fn encode_session(stages: &[[TileAccess<'_>; 2]]) -> io::Result<EncodedSession> {
    if !(2..=MAX_STAGES).contains(&stages.len()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid sparse stage count",
        ));
    }
    let mut plan = String::new();
    let mut data = Vec::new();
    let mut expected = Vec::new();
    let mut mappings = Vec::with_capacity(stages.len());
    let mut owners = vec![None; 2];
    let zeros = [0; PAYLOAD_BYTES];
    let mut prior = [None; 2];
    for stage in stages {
        let command = encode_stage(stage, &owners, SESSION_RESOURCES)?;
        plan.push_str(&command.text);
        owners = command.locations.into_iter().map(Some).collect();
        mappings.push(command.mappings);
        for (access, previous) in stage.iter().zip(&mut prior) {
            if let Some(upload) = access.upload {
                *previous = Some(upload);
            }
            data.extend_from_slice(access.upload.unwrap_or(&zeros));
            expected.extend_from_slice(previous.expect("stage assigns both slots"));
        }
    }
    Ok(EncodedSession {
        plan,
        data,
        expected,
        mappings,
    })
}

#[derive(Clone, Copy, Debug)]
pub struct PoolConfig {
    pub resources: u8,
    pub slots: u8,
}

pub struct LiveInfo {
    pub config: PoolConfig,
    pub adapter: String,
    pub mode: Mode,
    pub debug_layer: bool,
    pub allocated_bytes: u64,
}

pub struct LiveStage {
    pub fence: usize,
    pub mapping_calls: usize,
    /// Physical slot used by each request, in input order.
    pub slots: [usize; 2],
    pub outputs: [[u8; PAYLOAD_BYTES]; 2],
}

pub struct PoolStage {
    pub fence: usize,
    pub mapping_calls: usize,
    /// Physical slots and output bytes follow logical request order.
    pub slots: Vec<usize>,
    pub outputs: Vec<[u8; PAYLOAD_BYTES]>,
}

/// A bounded set of native allocations whose next stage is supplied by Rust
/// only after the previous fence and all readbacks have been checked.
pub struct LivePool<'a> {
    input: &'a mut dyn Write,
    output: &'a mut dyn BufRead,
    info: LiveInfo,
    owners: Vec<Option<Location>>,
    contents: Vec<[u8; PAYLOAD_BYTES]>,
    completed: usize,
    failed: bool,
}

pub fn run_live<T: Send>(
    worker: &Path,
    force_committed: bool,
    operation: impl FnOnce(&mut LivePool<'_>) -> io::Result<T> + Send,
) -> io::Result<T> {
    run_pool(
        worker,
        force_committed,
        PoolConfig {
            resources: SESSION_RESOURCES,
            slots: POOL_TILES as u8,
        },
        operation,
    )
}

/// Open up to eight buffers and backing slots in one scoped native worker.
/// Each stage supplies one distinct virtual tile per configured slot.
pub fn run_pool<T: Send>(
    worker: &Path,
    force_committed: bool,
    config: PoolConfig,
    operation: impl FnOnce(&mut LivePool<'_>) -> io::Result<T> + Send,
) -> io::Result<T> {
    if !(1..=MAX_POOL_ITEMS).contains(&config.resources)
        || !(1..=MAX_POOL_ITEMS).contains(&config.slots)
        || u32::from(config.slots) > u32::from(config.resources) * VIRTUAL_TILES
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid sparse pool shape",
        ));
    }
    let arg = if force_committed {
        "--committed"
    } else {
        "--auto"
    };
    let args = [
        arg.to_owned(),
        "--pool".to_owned(),
        config.resources.to_string(),
        config.slots.to_string(),
    ];
    run_worker_conversation(worker, args, |mut input, output| {
        let mut output = BufReader::new(output);
        if read_line(&mut output)? != b"VUMA-SPARSE-OPEN/1" {
            return Err(invalid());
        }
        let adapter = String::from_utf8(read_line(&mut output)?).map_err(|_| invalid())?;
        if adapter.is_empty() || adapter.chars().any(char::is_control) {
            return Err(invalid());
        }
        let line = read_line(&mut output)?;
        let text = std::str::from_utf8(&line).map_err(|_| invalid())?;
        let fields: Vec<_> = text.split_ascii_whitespace().collect();
        let [mode, debug, allocated] = fields.as_slice() else {
            return Err(invalid());
        };
        let (mode, tiles) = match *mode {
            "reserved" if !force_committed => (Mode::Reserved, u32::from(config.slots)),
            "committed" => (Mode::Committed, u32::from(config.resources) * VIRTUAL_TILES),
            _ => return Err(invalid()),
        };
        let debug_layer = match *debug {
            "0" => false,
            "1" => true,
            _ => return Err(invalid()),
        };
        let allocated_bytes = u64::from(tiles) * PAGE_SIZE as u64;
        if allocated.parse::<u64>().ok() != Some(allocated_bytes) {
            return Err(invalid());
        }
        let info = LiveInfo {
            config,
            adapter,
            mode,
            debug_layer,
            allocated_bytes,
        };
        let mut pool = LivePool {
            input: &mut input,
            output: &mut output,
            info,
            owners: vec![None; usize::from(config.slots)],
            contents: vec![[0; PAYLOAD_BYTES]; usize::from(config.slots)],
            completed: 0,
            failed: false,
        };
        let result = operation(&mut pool)?;
        if pool.failed {
            return Err(invalid());
        }
        drop(input);
        if !output.fill_buf()?.is_empty() {
            return Err(invalid());
        }
        Ok(result)
    })
}

impl LivePool<'_> {
    pub fn info(&self) -> &LiveInfo {
        &self.info
    }

    /// Assign physical slots while preserving requested tiles and output order.
    pub fn submit(&mut self, stage: &[TileAccess<'_>; 2]) -> io::Result<LiveStage> {
        let result = self.submit_many(stage)?;
        Ok(LiveStage {
            fence: result.fence,
            mapping_calls: result.mapping_calls,
            slots: result.slots.try_into().expect("two requests checked"),
            outputs: result.outputs.try_into().expect("two results confirmed"),
        })
    }

    /// Submit one access per slot. Existing tiles retain their physical
    /// assignments even if the request supplies them in a different order.
    pub fn submit_many(&mut self, stage: &[TileAccess<'_>]) -> io::Result<PoolStage> {
        if self.failed {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "sparse pool is closed",
            ));
        }
        if self.completed == MAX_STAGES || stage.len() != self.owners.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid sparse pool stage size",
            ));
        }
        let slots = select_slots(stage, &self.owners);
        let mut physical = vec![stage[0]; slots.len()];
        for (access, &slot) in stage.iter().zip(&slots) {
            physical[slot] = *access;
        }
        let command = encode_stage(&physical, &self.owners, self.info.config.resources)?;
        let mut expected = self.contents.clone();
        let zeros = [0; PAYLOAD_BYTES];
        self.failed = true;
        writeln!(self.input, "{}", command.text)?;
        for (access, contents) in physical.iter().zip(&mut expected) {
            self.input.write_all(access.upload.unwrap_or(&zeros))?;
            if let Some(upload) = access.upload {
                *contents = *upload;
            }
        }
        let fence = self.completed + 1;
        let mapping_calls = if self.info.mode == Mode::Reserved {
            command.mappings
        } else {
            0
        };
        if read_line(&mut self.output)?
            != format!("VUMA-SPARSE-NEXT/1 {fence} {mapping_calls}").as_bytes()
        {
            return Err(invalid());
        }
        let mut outputs = vec![[0; PAYLOAD_BYTES]; slots.len()];
        self.output.read_exact(outputs.as_flattened_mut())?;
        if outputs != expected {
            return Err(invalid());
        }
        let logical = slots.iter().map(|&slot| outputs[slot]).collect();
        self.completed = fence;
        self.owners = command.locations.into_iter().map(Some).collect();
        self.contents = outputs;
        self.failed = false;
        Ok(PoolStage {
            fence,
            mapping_calls,
            slots,
            outputs: logical,
        })
    }
}

fn select_slots(stage: &[TileAccess<'_>], owners: &[Option<Location>]) -> Vec<usize> {
    let mut free = vec![true; owners.len()];
    let assigned: Vec<_> = stage
        .iter()
        .map(|access| {
            let location = Some((access.resource, access.tile));
            let found = owners
                .iter()
                .zip(&free)
                .position(|(&owner, &available)| available && owner == location);
            if let Some(slot) = found {
                free[slot] = false;
            }
            found
        })
        .collect();
    let mut replacement = free
        .iter()
        .enumerate()
        .filter_map(|(slot, &available)| available.then_some(slot));
    assigned
        .into_iter()
        .map(|slot| slot.unwrap_or_else(|| replacement.next().expect("one slot per request")))
        .collect()
}

fn read_line(output: impl BufRead) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    output.take(512).read_until(b'\n', &mut line)?;
    if line.pop() != Some(b'\n') {
        return Err(invalid());
    }
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reordering_logical_accesses_preserves_physical_slots_and_output_order() {
        let first = [17; PAYLOAD_BYTES];
        let second = [23; PAYLOAD_BYTES];
        let mut input = Vec::new();
        let mut reply = b"VUMA-SPARSE-NEXT/1 1 2\n".to_vec();
        reply.extend_from_slice(&first);
        reply.extend_from_slice(&second);
        reply.extend_from_slice(b"VUMA-SPARSE-NEXT/1 2 0\n");
        reply.extend_from_slice(&first);
        reply.extend_from_slice(&second);
        let mut output = reply.as_slice();
        let mut pool = LivePool {
            input: &mut input,
            output: &mut output,
            info: LiveInfo {
                config: PoolConfig {
                    resources: 3,
                    slots: 2,
                },
                adapter: "fixture".into(),
                mode: Mode::Reserved,
                debug_layer: false,
                allocated_bytes: 131072,
            },
            owners: vec![None; 2],
            contents: vec![[0; PAYLOAD_BYTES]; 2],
            completed: 0,
            failed: false,
        };
        let access = |resource, upload| TileAccess {
            resource,
            tile: 0,
            upload,
        };
        pool.submit(&[access(0, Some(&first)), access(1, Some(&second))])
            .unwrap();
        let swapped = pool.submit(&[access(1, None), access(0, None)]).unwrap();
        assert_eq!(swapped.mapping_calls, 0);
        assert_eq!(swapped.slots, [1, 0]);
        assert_eq!(swapped.outputs, [second, first]);
    }

    #[test]
    fn overwriting_the_same_tile_keeps_its_mapping() {
        let bytes = [17; PAYLOAD_BYTES];
        let stage = [
            TileAccess {
                resource: 0,
                tile: 1,
                upload: Some(&bytes),
            },
            TileAccess {
                resource: 1,
                tile: 2,
                upload: None,
            },
        ];
        let command = encode_stage(&stage, &[Some((0, 1)), Some((1, 2))], 3).unwrap();
        assert_eq!(command.text, "011120");
        assert_eq!(command.mappings, 0);
    }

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
