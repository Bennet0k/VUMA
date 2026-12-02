// SPDX-License-Identifier: MPL-2.0

use crate::run_worker;
use std::{io, path::Path};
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

/// Verify an adaptive plan against two live allocations and one newcomer.
pub fn exercise_admission(worker: &Path, pinned: u64) -> io::Result<(u64, bool)> {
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
    if admit(
        2 * LOCAL_ALLOCATION_BYTES,
        LOCAL_ALLOCATION_BYTES,
        0,
        &residents,
    ) != Admission::Staged
    {
        return Err(io::Error::other(
            "in-flight allocation selected for eviction",
        ));
    }
    let Admission::Local { evict } = admit(
        2 * LOCAL_ALLOCATION_BYTES,
        LOCAL_ALLOCATION_BYTES,
        1,
        &residents,
    ) else {
        return Err(io::Error::other("no eligible completed buffer"));
    };
    let [victim] = *evict.as_slice() else {
        return Err(invalid());
    };
    let input: [[u8; PAYLOAD_BYTES]; 3] =
        [7, 17, 41].map(|seed| std::array::from_fn(|i| ((i * seed + seed) % 251) as u8));
    let reply = run_worker(worker, [victim.to_string()], input.as_flattened())?;
    let body = reply
        .strip_prefix(b"VUMA-ADAPTIVE/1\n")
        .ok_or_else(invalid)?;
    let split = body.iter().position(|&b| b == b'\n').ok_or_else(invalid)?;
    let yes = format!("{victim} 1 2 1 3");
    let no = format!("{victim} 0 2 1 3");
    let debug = match &body[..split] {
        value if value == yes.as_bytes() => true,
        value if value == no.as_bytes() => false,
        _ => return Err(invalid()),
    };
    let expected = [
        input[0],
        input[1],
        input[2],
        input[pinned as usize],
        input[0],
        input[1],
    ];
    if &body[split + 1..] != expected.as_flattened() {
        return Err(io::Error::other(
            "adaptive readback did not preserve all expected bytes",
        ));
    }
    Ok((victim, debug))
}

pub struct Session {
    pub debug_layer: bool,
    pub steps: Vec<(Snapshot, Placement)>,
    pub fence: usize,
    pub evictions: usize,
    pub restorations: usize,
    pub bytes_verified: usize,
}

/// Audit repeated native placement decisions against the Rust policy and verify
/// outputs from both new writes and reads after residency is restored.
pub fn exercise_session(worker: &Path) -> io::Result<Session> {
    let inputs: [[u8; PAYLOAD_BYTES]; 5] =
        [3, 5, 11, 17, 29].map(|seed| std::array::from_fn(|i| ((i * seed + seed) % 251) as u8));
    let reply = run_worker(worker, ["--session"], inputs.as_flattened())?;
    parse_session(&reply, &inputs)
}

fn parse_session(reply: &[u8], inputs: &[[u8; PAYLOAD_BYTES]; 5]) -> io::Result<Session> {
    let body = reply
        .strip_prefix(b"VUMA-RESIDENCY-SESSION/1\n")
        .ok_or_else(invalid)?;
    let mut fields = body.splitn(12, |&byte| byte == b'\n');
    let debug_layer = match fields.next() {
        Some(b"0") => false,
        Some(b"1") => true,
        _ => return Err(invalid()),
    };
    let caps = [
        LOCAL_ALLOCATION_BYTES,
        0,
        LOCAL_ALLOCATION_BYTES,
        0,
        LOCAL_ALLOCATION_BYTES,
    ];
    let mut steps = Vec::new();
    let mut expected = Vec::new();
    let mut local_payload = None;
    let mut active = false;
    let mut evictions = 0;
    let mut restorations = 0;
    for (cap, input) in caps.into_iter().zip(inputs) {
        let snapshot = snapshot(fields.next().ok_or_else(invalid)?)?;
        let placement = choose(snapshot.local, cap);
        let (label, action) = match placement {
            Placement::Resident => {
                let action = match (active, local_payload) {
                    (false, None) => "create",
                    (false, Some(previous)) => {
                        restorations += 1;
                        expected.push(previous);
                        "restore"
                    }
                    (true, _) => "none",
                };
                local_payload = Some(*input);
                active = true;
                ("resident", action)
            }
            Placement::Staged if active => {
                active = false;
                evictions += 1;
                ("staged", "evict")
            }
            Placement::Staged => ("staged", "none"),
        };
        expected.push(*input);
        let receipt = format!("{label} {action} {}", expected.len());
        if fields.next() != Some(receipt.as_bytes()) {
            return Err(invalid());
        }
        steps.push((snapshot, placement));
    }
    let payload = expected.as_flattened();
    if fields.next() != Some(payload) {
        return Err(invalid());
    }
    Ok(Session {
        debug_layer,
        steps,
        fence: expected.len(),
        evictions,
        restorations,
        bytes_verified: payload.len(),
    })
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
