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
}
