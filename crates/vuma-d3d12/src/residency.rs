// SPDX-License-Identifier: MPL-2.0

use crate::{run_worker, run_worker_conversation};
use std::{
    borrow::Borrow,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
};
use vuma_core::{workload::PAYLOAD_BYTES, PAGE_SIZE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    pub bytes: u64,
    pub usage: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    Resident,
    Staged,
}

pub const LOCAL_ALLOCATION_BYTES: u64 = PAGE_SIZE as u64;
const LOCAL_HEADROOM: u64 = 16 * 1024 * 1024;

pub fn choose(local: Budget, policy_cap: u64) -> Placement {
    let available = local
        .bytes
        .saturating_sub(local.usage)
        .saturating_sub(LOCAL_HEADROOM);
    if available.min(policy_cap) >= LOCAL_ALLOCATION_BYTES {
        Placement::Resident
    } else {
        Placement::Staged
    }
}

/// One local allocation that could be evicted to meet a policy budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resident {
    pub id: u64,
    pub bytes: u64,
    pub last_use: u64,
    pub busy_until: u64,
    pub pinned: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Admission {
    Local { evict: Vec<u64> },
    Staged,
}

/// Plan an admission within a process-owned soft cap. An unsuccessful plan
/// never supplies a partial list of victims. The caller must enforce the
/// returned order and confirm completion before reusing local budget.
pub fn admit(
    local_cap: u64,
    demand: u64,
    completed_fence: u64,
    residents: &[Resident],
) -> Admission {
    if demand > local_cap {
        return Admission::Staged;
    }
    let usage: u128 = residents
        .iter()
        .map(|resident| u128::from(resident.bytes))
        .sum();
    let mut shortfall = (usage + u128::from(demand)).saturating_sub(u128::from(local_cap));
    if shortfall == 0 {
        return Admission::Local { evict: vec![] };
    }
    let mut eligible: Vec<_> = residents
        .iter()
        .filter(|resident| {
            !resident.pinned && resident.busy_until <= completed_fence && resident.bytes != 0
        })
        .collect();
    eligible.sort_unstable_by_key(|resident| (resident.last_use, resident.id));
    let mut evict = Vec::new();
    for candidate in eligible {
        evict.push(candidate.id);
        shortfall = shortfall.saturating_sub(u128::from(candidate.bytes));
        if shortfall == 0 {
            return Admission::Local { evict };
        }
    }
    Admission::Staged
}

#[derive(Debug)]
pub struct Snapshot {
    pub local: Budget,
    pub non_local: Budget,
}

#[derive(Debug)]
pub struct Completed {
    pub debug_layer: bool,
    pub snapshots: Vec<Snapshot>,
    pub readback: [u8; PAYLOAD_BYTES],
}

pub fn budget(worker: &Path) -> io::Result<Snapshot> {
    let response = run_worker(worker, ["--query"], &[])?;
    let fields = response
        .strip_prefix(b"VUMA-BUDGET/1\n")
        .ok_or_else(invalid)?;
    snapshot(fields)
}

pub fn exercise(
    worker: &Path,
    placement: Placement,
    expected: &[u8; PAYLOAD_BYTES],
) -> io::Result<Completed> {
    let (arg, stages, status) = match placement {
        Placement::Resident => ("--resident", 4, "resident 1 1 2"),
        Placement::Staged => ("--staged", 2, "staged 0 0 1"),
    };
    let reply = run_worker(worker, [arg], expected)?;
    let body = reply
        .strip_prefix(b"VUMA-RESIDENCY/1\n")
        .ok_or_else(invalid)?;
    let mut fields = body.splitn(stages + 2, |&byte| byte == b'\n');
    let header = std::str::from_utf8(fields.next().ok_or_else(invalid)?).map_err(|_| invalid())?;
    let (actual, debug) = header.rsplit_once(' ').ok_or_else(invalid)?;
    if actual != status {
        return Err(invalid());
    }
    let debug_layer = match debug {
        "0" => false,
        "1" => true,
        _ => return Err(invalid()),
    };
    let snapshots = (0..stages)
        .map(|_| snapshot(fields.next().ok_or_else(invalid)?))
        .collect::<Result<_, _>>()?;
    let readback: [u8; PAYLOAD_BYTES] = fields
        .next()
        .ok_or_else(invalid)?
        .try_into()
        .map_err(|_| invalid())?;
    if readback != *expected {
        return Err(io::Error::other("residency readback differs from input"));
    }
    Ok(Completed {
        debug_layer,
        snapshots,
        readback,
    })
}

/// Apply the process cap and the available local segment budget together.
/// The reported usage includes the tracked local allocations in the plan.
pub fn admit_with_budget(
    local: Budget,
    policy_cap: u64,
    demand: u64,
    completed_fence: u64,
    residents: &[Resident],
) -> Admission {
    let owned = residents
        .iter()
        .fold(0u64, |sum, resident| sum.saturating_add(resident.bytes));
    let untracked = local.usage.saturating_sub(owned);
    let allowed = local
        .bytes
        .saturating_sub(untracked)
        .saturating_sub(LOCAL_HEADROOM);
    admit(allowed.min(policy_cap), demand, completed_fence, residents)
}

pub struct AdaptiveCompleted {
    pub placement: Placement,
    pub victim: Option<u64>,
    pub debug_layer: bool,
    pub budget: Snapshot,
}

/// Verify an eviction plan against two live allocations and one newcomer.
pub fn exercise_admission(worker: &Path, pinned: u64) -> io::Result<(u64, bool)> {
    let completed = exercise_admission_with_cap(worker, pinned, 2 * LOCAL_ALLOCATION_BYTES)?;
    let victim = completed
        .victim
        .ok_or_else(|| io::Error::other("local budget requires staged admission"))?;
    Ok((victim, completed.debug_layer))
}

/// Feed Rust a fresh DXGI budget after the first real fence and return only
/// after the chosen path has verified the newcomer and the two live buffers.
pub fn exercise_admission_with_cap(
    worker: &Path,
    pinned: u64,
    cap: u64,
) -> io::Result<AdaptiveCompleted> {
    if pinned > 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected pinned buffer 0 or 1",
        ));
    }
    let residents = [0, 1].map(|id| Resident {
        id,
        bytes: LOCAL_ALLOCATION_BYTES,
        last_use: id,
        busy_until: 1,
        pinned: id == pinned,
    });
    let payload: [[u8; PAYLOAD_BYTES]; 3] =
        [7, 17, 41].map(|seed| std::array::from_fn(|i| ((i * seed + seed) % 251) as u8));
    run_worker_conversation(worker, [pinned.to_string()], |mut input, output| {
        input.write_all(payload.as_flattened())?;
        let mut output = BufReader::new(output);
        if frame_line(&mut output)? != b"VUMA-ADAPTIVE/2" {
            return Err(invalid());
        }
        let debug_layer = match frame_line(&mut output)?.as_slice() {
            b"0 1" => false,
            b"1 1" => true,
            _ => return Err(invalid()),
        };
        let budget = snapshot(&frame_line(&mut output)?)?;
        let (choice, victim, placement) =
            match admit_with_budget(budget.local, cap, LOCAL_ALLOCATION_BYTES, 1, &residents) {
                Admission::Staged => (b'S', None, Placement::Staged),
                Admission::Local { evict } => match evict.as_slice() {
                    [] => (b'A', None, Placement::Resident),
                    &[victim] if victim < 2 && victim != pinned => {
                        (b'0' + victim as u8, Some(victim), Placement::Resident)
                    }
                    _ => return Err(invalid()),
                },
            };
        input.write_all(&[choice])?;
        drop(input);
        let receipt = format!("VUMA-ADAPTIVE-RESULT/2 {} 3", char::from(choice));
        if frame_line(&mut output)? != receipt.as_bytes() {
            return Err(invalid());
        }
        let expected = [
            payload[0],
            payload[1],
            payload[2],
            payload[pinned as usize],
            payload[0],
            payload[1],
        ];
        let mut bytes = [[0; PAYLOAD_BYTES]; 6];
        output.read_exact(bytes.as_flattened_mut())?;
        if bytes != expected || !output.fill_buf()?.is_empty() {
            return Err(invalid());
        }
        Ok(AdaptiveCompleted {
            placement,
            victim,
            debug_layer,
            budget,
        })
    })
}
pub struct MixedCompleted {
    pub debug_layer: bool,
    pub placement: Placement,
    pub buffer_bytes: u64,
    pub texture_bytes: u64,
    pub bytes_verified: usize,
}

/// Keep a native RGBA8 texture pinned while moving a byte buffer through
/// eviction and restoration. Under a zero cap, stage the newcomer instead.
pub fn exercise_mixed(worker: &Path, force_staged: bool) -> io::Result<MixedCompleted> {
    const IMAGE_BYTES: usize = 17 * 11 * 4;
    let buffers: [[u8; PAYLOAD_BYTES]; 2] =
        [13, 47].map(|seed| std::array::from_fn(|i| ((i * seed + 13) % 251) as u8));
    let image: [u8; IMAGE_BYTES] = std::array::from_fn(|i| ((i * 19 + 17) % 251) as u8);
    run_worker_conversation(worker, std::iter::empty::<&str>(), |mut input, output| {
        input.write_all(buffers.as_flattened())?;
        input.write_all(&image)?;
        let mut output = BufReader::new(output);
        let line = frame_line(&mut output)?;
        let header = std::str::from_utf8(&line).map_err(|_| invalid())?;
        let parts: Vec<_> = header.split_ascii_whitespace().collect();
        let ["VUMA-MIXED/1", debug, buffer_bytes, texture_bytes, "1"] = parts.as_slice() else {
            return Err(invalid());
        };
        let debug_layer = match *debug {
            "0" => false,
            "1" => true,
            _ => return Err(invalid()),
        };
        let allocation_bytes = |value: &str| {
            value
                .parse::<u64>()
                .ok()
                .filter(|&bytes| (1..=4 * 1024 * 1024).contains(&bytes))
                .ok_or_else(invalid)
        };
        let buffer_bytes = allocation_bytes(buffer_bytes)?;
        let texture_bytes = allocation_bytes(texture_bytes)?;
        let budget = snapshot(&frame_line(&mut output)?)?;
        let residents =
            [(0, buffer_bytes, false), (1, texture_bytes, true)].map(|(id, bytes, pinned)| {
                Resident {
                    id,
                    bytes,
                    last_use: id,
                    busy_until: 1,
                    pinned,
                }
            });
        let cap = if force_staged {
            0
        } else {
            buffer_bytes + texture_bytes
        };
        let (choice, placement) =
            match admit_with_budget(budget.local, cap, buffer_bytes, 1, &residents) {
                Admission::Staged => (b'S', Placement::Staged),
                Admission::Local { evict } if evict == [0] => (b'E', Placement::Resident),
                _ => return Err(invalid()),
            };
        input.write_all(&[choice])?;
        drop(input);

        let expected = format!("VUMA-MIXED-RESULT/1 {} 3", char::from(choice));
        if frame_line(&mut output)? != expected.as_bytes() {
            return Err(invalid());
        }
        for reference in [&buffers[0], &buffers[1], &buffers[0]] {
            let mut buffer_bytes = [0; PAYLOAD_BYTES];
            let mut image_bytes = [0; IMAGE_BYTES];
            output.read_exact(&mut buffer_bytes)?;
            output.read_exact(&mut image_bytes)?;
            if &buffer_bytes != reference || image_bytes != image {
                return Err(invalid());
            }
        }
        if !output.fill_buf()?.is_empty() {
            return Err(invalid());
        }
        Ok(MixedCompleted {
            debug_layer,
            placement,
            buffer_bytes,
            texture_bytes,
            bytes_verified: 3 * (PAYLOAD_BYTES + IMAGE_BYTES),
        })
    })
}

pub struct Session {
    pub debug_layer: bool,
    pub wakeups: Vec<BudgetWake>,
    pub steps: Vec<(Snapshot, Placement)>,
    pub fence: usize,
    pub evictions: usize,
    pub restorations: usize,
    pub bytes_verified: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BudgetWake {
    Notification,
    Timeout,
}

/// Drive each stage with the latest DXGI budget from the same worker process.
/// Both the new payload and any restored data must match before the next stage.
pub fn exercise_session(worker: &Path) -> io::Result<Session> {
    session(worker, false)
}

/// Subscribe to OS DXGI budget notifications before making placement decisions.
/// A bounded wait can also time out and fall back to a budget query.
pub fn exercise_watched_session(worker: &Path) -> io::Result<Session> {
    session(worker, true)
}

/// One caller-owned payload and the maximum local allocation allowed for its transfer.
pub struct Request {
    pub local_cap: u64,
    pub bytes: [u8; PAYLOAD_BYTES],
}

pub const MAX_REQUESTS: usize = 32;

/// Process 1 to 32 ordered requests in the same worker, using a fresh DXGI
/// budget before each placement decision. The cap applies to this worker only.
/// Returns the report after every readback and completion fence is verified.
pub fn run_requests(worker: &Path, requests: &[Request], watched: bool) -> io::Result<Session> {
    if !(1..=MAX_REQUESTS).contains(&requests.len()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected 1 to 32 residency requests",
        ));
    }
    let mode = if watched {
        "--watch-session"
    } else {
        "--session"
    };
    let count = requests.len().to_string();
    run_worker_conversation(worker, [mode, count.as_str()], |input, output| {
        exchange_session(input, BufReader::new(output), requests, watched)
    })
}

fn session(worker: &Path, watched: bool) -> io::Result<Session> {
    let inputs: [[u8; PAYLOAD_BYTES]; 5] =
        [3, 5, 11, 17, 29].map(|seed| std::array::from_fn(|i| ((i * seed + seed) % 251) as u8));
    let mode = if watched {
        "--watch-session"
    } else {
        "--session"
    };
    let requests = inputs.map(|bytes| Request {
        local_cap: 0,
        bytes,
    });
    let requests = requests_with_demo_caps(requests);
    run_worker_conversation(worker, [mode], |input, output| {
        exchange_session(input, BufReader::new(output), &requests, watched)
    })
}

fn requests_with_demo_caps(mut requests: [Request; 5]) -> [Request; 5] {
    for index in [0, 2, 4] {
        requests[index].local_cap = LOCAL_ALLOCATION_BYTES;
    }
    requests
}

fn exchange_session(
    mut commands: impl Write,
    mut output: impl BufRead,
    requests: &[Request],
    watched: bool,
) -> io::Result<Session> {
    if frame_line(&mut output)? != b"VUMA-RESIDENCY-SESSION/2" {
        return Err(invalid());
    }
    let debug_layer = match frame_line(&mut output)?.as_slice() {
        b"0" => false,
        b"1" => true,
        _ => return Err(invalid()),
    };
    let mut steps = Vec::new();
    let mut wakeups = Vec::new();
    let mut local_payload = None;
    let mut active = false;
    let mut evictions = 0;
    let mut restorations = 0;
    let mut fence = 0;
    for Request {
        local_cap,
        bytes: input,
    } in requests
    {
        if watched {
            wakeups.push(match frame_line(&mut output)?.as_slice() {
                b"notification" => BudgetWake::Notification,
                b"timeout" => BudgetWake::Timeout,
                _ => return Err(invalid()),
            });
        }
        let snapshot = snapshot(&frame_line(&mut output)?)?;
        let placement = choose(snapshot.local, *local_cap);
        let (command, label, action, restored) = match placement {
            Placement::Resident => {
                let (action, restored) = match (active, local_payload) {
                    (false, None) => ("create", None),
                    (false, Some(previous)) => {
                        restorations += 1;
                        ("restore", Some(previous))
                    }
                    (true, _) => ("none", None),
                };
                local_payload = Some(input);
                active = true;
                (b'R', "resident", action, restored)
            }
            Placement::Staged if active => {
                active = false;
                evictions += 1;
                (b'S', "staged", "evict", None)
            }
            Placement::Staged => (b'S', "staged", "none", None),
        };
        commands.write_all(&[command])?;
        commands.write_all(input)?;
        commands.flush()?;
        fence += 1 + usize::from(restored.is_some());
        let receipt = format!("{label} {action} {fence}");
        if frame_line(&mut output)? != receipt.as_bytes() {
            return Err(invalid());
        }
        let mut bytes = [0; PAYLOAD_BYTES];
        for expected in restored.into_iter().chain([input]) {
            output.read_exact(&mut bytes)?;
            if bytes != *expected {
                return Err(invalid());
            }
        }
        steps.push((snapshot, placement));
    }
    drop(commands);
    if !output.fill_buf()?.is_empty() {
        return Err(invalid());
    }
    Ok(Session {
        debug_layer,
        wakeups,
        steps,
        fence,
        evictions,
        restorations,
        bytes_verified: fence * PAYLOAD_BYTES,
    })
}

/// One request for either of two independently retained local buffers.
pub struct PairRequest {
    pub slot: u8,
    pub request: Request,
}

pub struct PairStep {
    pub fence: u64,
    pub slot: u8,
    pub budget: Snapshot,
    pub placement: Placement,
    pub evicted_mask: u8,
    pub restored: bool,
}

pub struct PairSession {
    pub debug_layer: bool,
    pub steps: Vec<PairStep>,
    pub fence: u64,
    pub evictions: usize,
    pub restorations: usize,
    pub bytes_verified: usize,
}

/// Apply one shared local cap per request to two independent GPU buffers.
/// A staged transfer leaves the prior local contents of either buffer intact.
pub fn run_pair(worker: &Path, requests: &[PairRequest]) -> io::Result<PairSession> {
    if !(1..=MAX_REQUESTS).contains(&requests.len()) || requests.iter().any(|r| r.slot >= 2) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected 1 to 32 requests for slots 0 and 1",
        ));
    }
    let mut requests = requests.iter();
    run_pair_source(worker, requests.len(), move |_, _| {
        requests.next().ok_or_else(invalid)
    })
}

/// Request each payload after the current DXGI budget and all earlier
/// verified results are available. The callback runs on the worker exchange
/// thread. Returning an error ends the session before sending that request.
pub fn run_pair_live(
    worker: &Path,
    count: usize,
    decide: impl FnMut(&Snapshot, &PairSession) -> io::Result<PairRequest> + Send,
) -> io::Result<PairSession> {
    run_pair_source(worker, count, decide)
}

fn run_pair_source<R: Borrow<PairRequest>>(
    worker: &Path,
    count: usize,
    decide: impl FnMut(&Snapshot, &PairSession) -> io::Result<R> + Send,
) -> io::Result<PairSession> {
    if !(1..=MAX_REQUESTS).contains(&count) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected 1 to 32 residency requests",
        ));
    }
    let count_arg = count.to_string();
    run_worker_conversation(worker, ["--pair-session", &count_arg], |input, output| {
        exchange_live_pair(input, BufReader::new(output), count, decide)
    })
}

fn exchange_live_pair<R: Borrow<PairRequest>>(
    mut commands: impl Write,
    mut output: impl BufRead,
    count: usize,
    mut decide: impl FnMut(&Snapshot, &PairSession) -> io::Result<R>,
) -> io::Result<PairSession> {
    if frame_line(&mut output)? != b"VUMA-RESIDENCY-PAIR/1" {
        return Err(invalid());
    }
    let debug_layer = match frame_line(&mut output)?.as_slice() {
        b"0" => false,
        b"1" => true,
        _ => return Err(invalid()),
    };
    let mut report = PairSession {
        debug_layer,
        steps: Vec::with_capacity(count),
        fence: 0,
        evictions: 0,
        restorations: 0,
        bytes_verified: 0,
    };
    let mut resident = [None; 2];
    let mut payloads = [None; 2];
    for _ in 0..count {
        let budget = snapshot(&frame_line(&mut output)?)?;
        let next = decide(&budget, &report)?;
        let PairRequest { slot, request } = next.borrow();
        let target = usize::from(*slot);
        if target >= resident.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected slot 0 or 1",
            ));
        }
        let residents: Vec<_> = resident
            .iter()
            .copied()
            .flatten()
            .map(|mut item: Resident| {
                item.pinned = item.id == u64::from(*slot);
                item
            })
            .collect();
        let demand = if resident[target].is_some() {
            0
        } else {
            LOCAL_ALLOCATION_BYTES
        };
        let (mode, mask, saved, action) = match admit_with_budget(
            budget.local,
            request.local_cap,
            demand,
            report.fence,
            &residents,
        ) {
            Admission::Staged => (b'S', 0u8, None, "none"),
            Admission::Local { evict } => {
                let mask = evict.iter().fold(0u8, |mask, id| mask | (1 << id));
                match (resident[target].is_some(), payloads[target].as_ref()) {
                    (true, _) => (b'R', mask, None, "none"),
                    (false, None) => (b'R', mask, None, "create"),
                    (false, Some(previous)) => (b'R', mask, Some(previous), "restore"),
                }
            }
        };
        commands.write_all(&[*slot, mode, mask])?;
        commands.write_all(&request.bytes)?;
        commands.flush()?;
        let restored = saved.is_some();
        let fence = report.fence + 1 + u64::from(restored);
        let receipt = format!("{slot} {} {action} {mask} {fence}", char::from(mode));
        if frame_line(&mut output)? != receipt.as_bytes() {
            return Err(invalid());
        }
        let mut bytes = [0; PAYLOAD_BYTES];
        for expected in saved.into_iter().chain([&request.bytes]) {
            output.read_exact(&mut bytes)?;
            if &bytes != expected {
                return Err(invalid());
            }
        }
        for (index, item) in resident.iter_mut().enumerate() {
            if mask & (1 << index) != 0 {
                *item = None;
            }
        }
        if mode == b'R' {
            resident[target] = Some(Resident {
                id: u64::from(*slot),
                bytes: LOCAL_ALLOCATION_BYTES,
                last_use: fence,
                busy_until: fence,
                pinned: false,
            });
            payloads[target] = Some(request.bytes);
        }
        report.steps.push(PairStep {
            fence,
            slot: *slot,
            budget,
            placement: if mode == b'R' {
                Placement::Resident
            } else {
                Placement::Staged
            },
            evicted_mask: mask,
            restored,
        });
        report.evictions += mask.count_ones() as usize;
        report.restorations += usize::from(restored);
        report.fence = fence;
        report.bytes_verified = fence as usize * PAYLOAD_BYTES;
    }
    drop(commands);
    if !output.fill_buf()?.is_empty() {
        return Err(invalid());
    }
    Ok(report)
}

fn frame_line(output: &mut impl BufRead) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    output.take(128).read_until(b'\n', &mut line)?;
    if line.pop() != Some(b'\n') {
        return Err(invalid());
    }
    Ok(line)
}
fn snapshot(fields: &[u8]) -> io::Result<Snapshot> {
    let line = std::str::from_utf8(fields).map_err(|_| invalid())?;
    let numbers = line
        .split_ascii_whitespace()
        .map(|value| value.parse::<u64>().map_err(|_| invalid()))
        .collect::<Result<Vec<_>, _>>()?;
    let [local_budget, local_usage, non_local_budget, non_local_usage] = numbers.as_slice() else {
        return Err(invalid());
    };
    Ok(Snapshot {
        local: Budget {
            bytes: *local_budget,
            usage: *local_usage,
        },
        non_local: Budget {
            bytes: *non_local_budget,
            usage: *non_local_usage,
        },
    })
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid DXGI budget or residency response",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a native residency worker and a hardware adapter"]
    fn caller_requests_use_real_residency_worker() {
        let worker = std::env::var_os("VUMA_RESIDENCY_WORKER").expect("residency worker path");
        let require_debug = std::env::var_os("VUMA_REQUIRE_DEBUG_LAYER").is_some();
        let requests = [
            0,
            LOCAL_ALLOCATION_BYTES,
            LOCAL_ALLOCATION_BYTES,
            0,
            LOCAL_ALLOCATION_BYTES,
            0,
            0,
            LOCAL_ALLOCATION_BYTES,
        ]
        .iter()
        .enumerate()
        .map(|(index, &local_cap)| Request {
            local_cap,
            bytes: std::array::from_fn(|i| ((i * (index + 2) + index) % 251) as u8),
        })
        .collect::<Vec<_>>();
        let single = run_requests(Path::new(&worker), &requests[..1], false).unwrap();
        assert_eq!(
            (single.steps.len(), single.fence, single.bytes_verified),
            (1, 1, PAYLOAD_BYTES)
        );
        let report = run_requests(Path::new(&worker), &requests, true).unwrap();
        assert!(!require_debug || (single.debug_layer && report.debug_layer));
        assert_eq!(report.steps.len(), requests.len());
        assert_eq!(report.wakeups.len(), requests.len());
        assert_eq!(
            (report.evictions, report.restorations, report.fence),
            (2, 2, 10)
        );
        assert_eq!(report.bytes_verified, 10 * PAYLOAD_BYTES);
        let full: Vec<_> = (0..MAX_REQUESTS)
            .map(|i| Request {
                local_cap: 0,
                bytes: [i as u8; PAYLOAD_BYTES],
            })
            .collect();
        let capped = run_requests(Path::new(&worker), &full, false).unwrap();
        assert_eq!(capped.fence, MAX_REQUESTS);
        assert_eq!(capped.bytes_verified, MAX_REQUESTS * PAYLOAD_BYTES);
        assert!(capped
            .steps
            .iter()
            .all(|(_, placement)| *placement == Placement::Staged));
        println!(
            "caller residency | requests=8 | fences=10 | bytes_verified={} | debug_layer={}",
            report.bytes_verified, report.debug_layer
        );
    }

    #[test]
    #[ignore = "requires a native residency worker and a hardware adapter"]
    fn pair_preserves_two_buffers_under_real_dxgi_pressure() {
        let worker = std::env::var_os("VUMA_RESIDENCY_WORKER").expect("residency worker path");
        let require_debug = std::env::var_os("VUMA_REQUIRE_DEBUG_LAYER").is_some();
        let requests: Vec<_> = [
            (0, 1),
            (1, 2),
            (1, 1),
            (0, 0),
            (0, 1),
            (1, 1),
            (0, 2),
            (1, 2),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (slot, slots_allowed))| PairRequest {
            slot,
            request: Request {
                local_cap: slots_allowed * LOCAL_ALLOCATION_BYTES,
                bytes: std::array::from_fn(|i| ((i * (index + 2) + index) % 251) as u8),
            },
        })
        .collect();
        let report = run_pair(Path::new(&worker), &requests).unwrap();
        assert!(!require_debug || report.debug_layer);
        assert_eq!(
            (report.evictions, report.restorations, report.fence),
            (3, 3, 11)
        );
        assert_eq!(report.bytes_verified, 11 * PAYLOAD_BYTES);
        let masks: Vec<_> = report.steps.iter().map(|step| step.evicted_mask).collect();
        assert_eq!(masks, [0, 0, 1, 0, 2, 1, 0, 0]);
        assert_eq!(report.steps[3].placement, Placement::Staged);
        assert!(report.steps[4..7].iter().all(|step| step.restored));
        let live = run_pair_live(Path::new(&worker), 3, |budget, progress| {
            assert!(budget.local.bytes > 0);
            let slot = if let Some(previous) = progress.steps.last() {
                assert_eq!(previous.placement, Placement::Resident);
                assert!(progress.bytes_verified >= PAYLOAD_BYTES);
                1 - previous.slot
            } else {
                0
            };
            Ok(PairRequest {
                slot,
                request: Request {
                    local_cap: LOCAL_ALLOCATION_BYTES,
                    bytes: [progress.fence as u8; PAYLOAD_BYTES],
                },
            })
        })
        .unwrap();
        assert!(!require_debug || live.debug_layer);
        assert!(live.steps[2].restored);
        assert_eq!(
            (
                live.fence,
                live.evictions,
                live.restorations,
                live.bytes_verified
            ),
            (4, 2, 1, 4 * PAYLOAD_BYTES)
        );
        let cancelled = run_pair_live(Path::new(&worker), 2, |_, progress| {
            if progress.steps.is_empty() {
                Ok(PairRequest {
                    slot: 0,
                    request: Request {
                        local_cap: 0,
                        bytes: [9; PAYLOAD_BYTES],
                    },
                })
            } else {
                Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "caller cancelled after verified transfer",
                ))
            }
        });
        assert_eq!(
            cancelled.err().expect("cancelled session").kind(),
            io::ErrorKind::Interrupted
        );
        println!(
            "live paired residency | requests=3 | bytes_verified={} | cancellation=verified",
            live.bytes_verified
        );
        println!(
            "paired residency | requests=8 | fences=11 | bytes_verified={} | debug_layer={}",
            report.bytes_verified, report.debug_layer
        );
    }

    #[test]
    fn live_pair_only_exposes_verified_steps_and_current_budget() {
        let first = [17; PAYLOAD_BYTES];
        let second = [23; PAYLOAD_BYTES];
        let mut reply = b"VUMA-RESIDENCY-PAIR/1\n1\n67108864 0 0 0\n0 R create 0 1\n".to_vec();
        reply.extend_from_slice(&first);
        reply.extend_from_slice(b"8388608 0 0 0\n1 S none 0 2\n");
        reply.extend_from_slice(&second);
        let mut calls = 0;
        let result = exchange_live_pair(io::sink(), reply.as_slice(), 2, |budget, progress| {
            assert_eq!(progress.steps.len(), calls);
            assert_eq!(progress.bytes_verified, calls * PAYLOAD_BYTES);
            let bytes = if calls == 0 {
                first
            } else {
                assert_eq!(budget.local.bytes, 8_388_608);
                assert_eq!(progress.steps[0].placement, Placement::Resident);
                second
            };
            let slot = calls as u8;
            calls += 1;
            Ok(PairRequest {
                slot,
                request: Request {
                    local_cap: LOCAL_ALLOCATION_BYTES,
                    bytes,
                },
            })
        })
        .unwrap();
        assert_eq!(result.steps[1].placement, Placement::Staged);
        assert_eq!(calls, 2);
        let first_byte = b"VUMA-RESIDENCY-PAIR/1\n1\n67108864 0 0 0\n0 R create 0 1\n".len();
        reply[first_byte] ^= 1;
        let mut calls = 0;
        let error = exchange_live_pair(io::sink(), reply.as_slice(), 2, |_, _| {
            calls += 1;
            Ok(PairRequest {
                slot: 0,
                request: Request {
                    local_cap: LOCAL_ALLOCATION_BYTES,
                    bytes: first,
                },
            })
        });
        assert!(error.is_err());
        assert_eq!(calls, 1);
    }

    #[test]
    fn pair_revalidates_evicted_slot_before_overwriting_it() {
        let requests = [
            PairRequest {
                slot: 0,
                request: Request {
                    local_cap: LOCAL_ALLOCATION_BYTES,
                    bytes: [9; PAYLOAD_BYTES],
                },
            },
            PairRequest {
                slot: 1,
                request: Request {
                    local_cap: LOCAL_ALLOCATION_BYTES,
                    bytes: [4; PAYLOAD_BYTES],
                },
            },
            PairRequest {
                slot: 0,
                request: Request {
                    local_cap: LOCAL_ALLOCATION_BYTES,
                    bytes: [7; PAYLOAD_BYTES],
                },
            },
        ];
        let mut reply = b"VUMA-RESIDENCY-PAIR/1\n1\n".to_vec();
        for (index, label) in ["0 R create 0 1", "1 R create 1 2", "0 R restore 2 4"]
            .into_iter()
            .enumerate()
        {
            reply.extend(format!("67108864 0 0 0\n{label}\n").bytes());
            if index == 2 {
                reply.extend_from_slice(&requests[0].request.bytes);
            }
            reply.extend_from_slice(&requests[index].request.bytes);
        }
        let mut commands = Vec::new();
        let mut source = requests.iter();
        let report = exchange_live_pair(&mut commands, reply.as_slice(), requests.len(), |_, _| {
            source.next().ok_or_else(invalid)
        })
        .unwrap();
        assert_eq!(
            (report.evictions, report.restorations, report.fence),
            (2, 1, 4)
        );
        assert_eq!(&commands[..3], &[0, b'R', 0]);
        assert_eq!(
            &commands[PAYLOAD_BYTES + 3..PAYLOAD_BYTES + 6],
            &[1, b'R', 1]
        );
        assert_eq!(
            &commands[2 * (PAYLOAD_BYTES + 3)..2 * (PAYLOAD_BYTES + 3) + 3],
            &[0, b'R', 2]
        );
        let restore_offset = reply.len() - 2 * PAYLOAD_BYTES;
        reply[restore_offset] ^= 1;
        let mut source = requests.iter();
        assert!(
            exchange_live_pair(io::sink(), reply.as_slice(), requests.len(), |_, _| source
                .next()
                .ok_or_else(invalid))
            .is_err()
        );
    }

    #[test]
    fn accepts_caller_requests_with_distinct_limits_and_payloads() {
        let requests = [
            Request {
                local_cap: LOCAL_ALLOCATION_BYTES,
                bytes: [9; PAYLOAD_BYTES],
            },
            Request {
                local_cap: 0,
                bytes: [4; PAYLOAD_BYTES],
            },
            Request {
                local_cap: LOCAL_ALLOCATION_BYTES,
                bytes: [7; PAYLOAD_BYTES],
            },
        ];
        let mut reply = b"VUMA-RESIDENCY-SESSION/2\n1\n".to_vec();
        for (index, label) in ["resident create 1", "staged evict 2", "resident restore 4"]
            .into_iter()
            .enumerate()
        {
            reply.extend(format!("67108864 0 0 0\n{label}\n").bytes());
            if index == 2 {
                reply.extend_from_slice(&requests[0].bytes);
            }
            reply.extend_from_slice(&requests[index].bytes);
        }
        let mut commands = Vec::new();
        let report = exchange_session(&mut commands, reply.as_slice(), &requests, false).unwrap();
        assert_eq!(
            (
                report.steps.len(),
                report.fence,
                report.evictions,
                report.restorations
            ),
            (3, 4, 1, 1)
        );
        for (index, code) in b"RSR".iter().enumerate() {
            let at = index * (PAYLOAD_BYTES + 1);
            assert_eq!(commands[at], *code);
            assert_eq!(
                commands[at + 1..at + 1 + PAYLOAD_BYTES],
                requests[index].bytes
            );
        }
        let missing = Path::new("missing-worker-for-input-validation");
        assert_eq!(
            run_requests(missing, &[], false).err().unwrap().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn chooses_from_each_observed_budget_and_checks_restored_bytes() {
        let inputs = [
            [1; PAYLOAD_BYTES],
            [2; PAYLOAD_BYTES],
            [3; PAYLOAD_BYTES],
            [4; PAYLOAD_BYTES],
            [5; PAYLOAD_BYTES],
        ];
        let mut reply = b"VUMA-RESIDENCY-SESSION/2\n1\n".to_vec();
        let cases = [
            (0, "staged none 1"),
            (67_108_864, "staged none 2"),
            (67_108_864, "resident create 3"),
            (67_108_864, "staged evict 4"),
            (67_108_864, "resident restore 6"),
        ];
        for (index, (budget, receipt)) in cases.into_iter().enumerate() {
            reply.extend(format!("{budget} 0 0 0\n{receipt}\n").bytes());
            if index == 4 {
                reply.extend_from_slice(&inputs[2]);
            }
            reply.extend_from_slice(&inputs[index]);
        }
        let requests = requests_with_demo_caps(inputs.map(|bytes| Request {
            local_cap: 0,
            bytes,
        }));
        let mut commands = Vec::new();
        let report = exchange_session(&mut commands, reply.as_slice(), &requests, false).unwrap();
        let observed: Vec<_> = commands
            .as_chunks::<{ PAYLOAD_BYTES + 1 }>()
            .0
            .iter()
            .map(|command| command[0])
            .collect();
        assert_eq!(observed, b"SSRSR");
        assert_eq!(
            (report.fence, report.evictions, report.restorations),
            (6, 1, 1)
        );
        reply.push(0);
        assert!(exchange_session(io::sink(), reply.as_slice(), &requests, false).is_err());
    }

    #[test]
    fn places_locally_only_when_headroom_and_policy_cap_both_allow_it() {
        let local = Budget {
            bytes: LOCAL_HEADROOM + LOCAL_ALLOCATION_BYTES,
            usage: 0,
        };
        assert_eq!(choose(local, LOCAL_ALLOCATION_BYTES), Placement::Resident);
        assert_eq!(choose(local, LOCAL_ALLOCATION_BYTES - 1), Placement::Staged);
        assert_eq!(
            choose(Budget { usage: 1, ..local }, u64::MAX),
            Placement::Staged
        );
        assert_eq!(
            choose(
                Budget {
                    usage: u64::MAX,
                    ..local
                },
                u64::MAX
            ),
            Placement::Staged
        );
    }

    #[test]
    fn dxgi_usage_restricts_admission_before_and_after_a_fence() {
        let allocation = LOCAL_ALLOCATION_BYTES;
        let residents = [0, 1].map(|id| Resident {
            id,
            bytes: allocation,
            last_use: id,
            busy_until: 1,
            pinned: id == 1,
        });
        let budget = Budget {
            bytes: LOCAL_HEADROOM + 4 * allocation,
            usage: 4 * allocation,
        };
        assert_eq!(
            admit_with_budget(budget, u64::MAX, allocation, 0, &residents),
            Admission::Staged
        );
        assert_eq!(
            admit_with_budget(budget, u64::MAX, allocation, 1, &residents),
            Admission::Local { evict: vec![0] }
        );
        let smaller = Budget {
            bytes: budget.bytes - 1,
            ..budget
        };
        assert_eq!(
            admit_with_budget(smaller, u64::MAX, allocation, 1, &residents),
            Admission::Staged
        );
    }

    #[test]
    fn skips_in_flight_and_pinned_victims_then_evicts_oldest_completed_buffer() {
        let residents = [
            Resident {
                id: 8,
                bytes: 64,
                last_use: 1,
                busy_until: 3,
                pinned: false,
            },
            Resident {
                id: 9,
                bytes: 64,
                last_use: 0,
                busy_until: 1,
                pinned: true,
            },
            Resident {
                id: 10,
                bytes: 64,
                last_use: 4,
                busy_until: 2,
                pinned: false,
            },
        ];
        assert_eq!(admit(192, 64, 1, &residents), Admission::Staged);
        assert_eq!(
            admit(192, 64, 2, &residents),
            Admission::Local { evict: vec![10] }
        );
        assert_eq!(
            admit(192, 64, 3, &residents),
            Admission::Local { evict: vec![8] }
        );
        assert_eq!(admit(192, 192, 3, &residents), Admission::Staged);
    }
}
