// SPDX-License-Identifier: MPL-2.0

use crate::{
    invalid_reply, run_worker, run_worker_conversation, run_worker_conversation_with_progress,
    run_worker_with_reply_limit,
};
use std::{
    collections::{BTreeMap, HashSet},
    io::{self, BufRead, BufReader, Read, Write},
    ops::Range,
    path::Path,
    process::{ChildStdin, ChildStdout},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc, Mutex, Weak,
    },
};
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
    validate_handoff(resource, fence, ready)?;
    let ready_arg = ready.to_string();
    let reply = run_worker(worker, [resource, fence, &ready_arg], &[])?;
    verify_reply(&reply, ready, expected)
}

/// Read a 4 KiB window of a shared allocation at the given byte offset.
pub fn verify_shared_window(
    worker: &Path,
    resource: &str,
    fence: &str,
    ready: u64,
    offset: u64,
    expected: &[u8; PAYLOAD_BYTES],
) -> io::Result<SharedRead> {
    validate_handoff(resource, fence, ready)?;
    if offset.checked_add(PAYLOAD_BYTES as u64).is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "shared window offset overflows",
        ));
    }
    let ready_arg = ready.to_string();
    let offset = offset.to_string();
    let reply = run_worker(
        worker,
        ["--window", &offset, resource, fence, &ready_arg],
        &[],
    )?;
    verify_reply(&reply, ready, expected)
}

/// Read and verify up to 1 MiB in one transfer from a caller-owned buffer.
/// The ownership and fencing requirements match `verify_shared_buffer`.
pub fn verify_shared_range(
    worker: &Path,
    resource: &str,
    fence: &str,
    ready: u64,
    offset: u64,
    expected: &[u8],
) -> io::Result<SharedRead> {
    let read = read_shared_range(worker, resource, fence, ready, offset, expected.len())?;
    if read.bytes != expected {
        return Err(invalid_reply());
    }
    Ok(SharedRead {
        debug_layer: read.debug_layer,
        owner_fence: read.owner_fence,
        read_fence: read.read_fence,
        bytes_verified: read.bytes.len(),
    })
}

/// Bytes copied by VUMA from shared memory after a confirmed handoff.
pub struct SharedRange {
    pub debug_layer: bool,
    pub owner_fence: u64,
    pub read_fence: u64,
    pub bytes: Vec<u8>,
}

/// Read up to 1 MiB from shared memory using VUMA-owned readback storage.
/// The caller keeps the resource and fence alive and grants exclusive access
/// in COMMON state until this call returns. Signal only after GPU writes finish.
pub fn read_shared_range(
    worker: &Path,
    resource: &str,
    fence: &str,
    ready: u64,
    offset: u64,
    length: usize,
) -> io::Result<SharedRange> {
    validate_handoff(resource, fence, ready)?;
    if !(1..=1024 * 1024).contains(&length) || offset.checked_add(length as u64).is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid shared read range",
        ));
    }
    let size = length.to_string();
    let offset = offset.to_string();
    let ready_arg = ready.to_string();
    let reply = run_worker_with_reply_limit(
        worker,
        ["--read-span", &offset, &size, resource, fence, &ready_arg],
        &[],
        length as u64 + 128,
    )?;
    let (debug_layer, owner_fence, bytes) = parse_shared_read(&reply, ready)?;
    if bytes.len() != length {
        return Err(invalid_reply());
    }
    Ok(SharedRange {
        debug_layer,
        owner_fence,
        read_fence: 1,
        bytes: bytes.to_vec(),
    })
}

pub enum SharedMigration<'a> {
    Ready(&'a SharedAllocation),
    Evicted { local_usage: u64 },
    Restored { ready: u64 },
}

/// Action requested after a migration event. Retirement without restoring is available only
/// after a confirmed eviction, while no GPU client holds the allocation.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MigrationAction {
    Continue,
    RetireEvicted,
    RetireResident,
    /// Publish a fresh handoff without evicting the resident buffer.
    ReuseResident,
}

/// Exercise a placement cycle on a VUMA-owned read-only payload. Complete
/// each resident handoff by signaling and dropping all imported references.
/// Use the evicted step for other work without accessing this buffer.
pub fn run_shared_migration(
    worker: &Path,
    names: [&str; 3],
    local_cap: u64,
    initial: &[u8],
    step: impl FnMut(SharedMigration<'_>) -> io::Result<()> + Send,
) -> io::Result<()> {
    run_shared_migration_cycles(worker, names, local_cap, initial, 1, step)
}

/// Repeat eviction and restoration in the same allocation. After each restored
/// handoff the consumer signals the reported ready value and drops its imports.
pub fn run_shared_migration_cycles(
    worker: &Path,
    names: [&str; 3],
    local_cap: u64,
    initial: &[u8],
    cycles: u8,
    mut step: impl FnMut(SharedMigration<'_>) -> io::Result<()> + Send,
) -> io::Result<()> {
    migrate_shared(worker, names, local_cap, initial, cycles, None, |event| {
        step(event).map(|()| MigrationAction::Continue)
    })
}

#[derive(Clone, Copy)]
enum MigrationAccess {
    ReadOnly,
    CopyWrite,
    ShaderWrite,
}

#[derive(Clone, Copy)]
struct MigrationPool<'a> {
    pool: &'a SharedAllocationPool,
    access: MigrationAccess,
    progress: Option<&'a AtomicU64>,
}

fn migrate_shared(
    worker: &Path,
    names: [&str; 3],
    local_cap: u64,
    initial: &[u8],
    cycles: u8,
    mode: Option<MigrationPool<'_>>,
    mut step: impl FnMut(SharedMigration<'_>) -> io::Result<MigrationAction> + Send,
) -> io::Result<()> {
    let progress = mode.and_then(|mode| mode.progress);
    if !(1..=32).contains(&cycles) && !(cycles == 0 && progress.is_some()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected 1 to 32 migration cycles",
        ));
    }
    let [resource, producer, consumer] = names;
    validate_write_handoff(resource, producer, consumer, 1)?;
    if !(PAYLOAD_BYTES..=1024 * 1024).contains(&initial.len()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "migration requires 4 KiB to 1 MiB",
        ));
    }
    let cap = local_cap.to_string();
    let size = initial.len().to_string();
    let cycle_arg = cycles.to_string();
    let pool = mode.map(|mode| mode.pool);
    let command = match mode.map(|mode| mode.access) {
        Some(MigrationAccess::ShaderWrite) => "--allocate-cycle-uav",
        Some(MigrationAccess::CopyWrite) => "--allocate-cycle-writable",
        _ => "--allocate-cycle",
    };
    let mut charged = local_cap;
    let mut published = false;
    if let Some(pool) = pool {
        pool.reserve(charged)?;
    }
    let result = run_worker_conversation_with_progress(
        worker,
        [
            command, resource, producer, &cap, &size, consumer, &cycle_arg,
        ],
        progress,
        |mut input, output| {
            let mut output = BufReader::new(output);
            input.write_all(initial)?;
            input.flush()?;
            if shared_line(&mut output)? != b"VUMA-SHARED-ALLOCATE/1\n" {
                return Err(invalid_reply());
            }
            let line = shared_line(&mut output)?;
            let mut allocation = parse_allocation(&line[..line.len() - 1], local_cap)?;
            if allocation.allocation_bytes < initial.len() as u64 {
                return Err(invalid_reply());
            }
            published = true;
            if let Some(pool) = pool {
                pool.release(charged - allocation.allocation_bytes);
                charged = allocation.allocation_bytes;
            }
            let mut action = step(SharedMigration::Ready(&allocation))?;
            let mut last_ready = 1;
            let max_fence = if cycles == 0 {
                u64::MAX - 1
            } else {
                u64::from(cycles) + 1
            };
            for ready in 2..=max_fence {
                if action == MigrationAction::RetireResident {
                    break;
                }
                if action == MigrationAction::ReuseResident {
                    input.write_all(b"H")?;
                    input.flush()?;
                    if shared_line(&mut output)? != format!("reused {ready}\n").as_bytes() {
                        return Err(invalid_reply());
                    }
                    allocation.ready = ready;
                    last_ready = ready;
                    action = step(SharedMigration::Ready(&allocation))?;
                    continue;
                }
                if action != MigrationAction::Continue {
                    return Err(invalid_reply());
                }
                input.write_all(b"E")?;
                input.flush()?;
                let line = shared_line(&mut output)?;
                let local_usage = std::str::from_utf8(&line)
                    .map_err(|_| invalid_reply())?
                    .strip_prefix("evicted ")
                    .ok_or_else(invalid_reply)?
                    .trim_end()
                    .parse()
                    .map_err(|_| invalid_reply())?;
                if let Some(pool) = pool {
                    pool.release(charged);
                    charged = 0;
                }
                let next = step(SharedMigration::Evicted { local_usage })?;
                if next == MigrationAction::RetireEvicted {
                    input.write_all(b"X")?;
                    drop(input);
                    if shared_line(&mut output)? != b"retired-evicted\n"
                        || !output.fill_buf()?.is_empty()
                    {
                        return Err(invalid_reply());
                    }
                    return Ok(());
                }
                if next != MigrationAction::Continue {
                    return Err(invalid_reply());
                }
                if let Some(pool) = pool {
                    pool.reserve(allocation.allocation_bytes)?;
                    charged = allocation.allocation_bytes;
                }
                input.write_all(b"R")?;
                input.flush()?;
                parse_restored(&shared_line(&mut output)?, ready, initial.len())?;
                last_ready = ready;
                action = step(SharedMigration::Restored { ready })?;
            }
            if action == MigrationAction::RetireEvicted {
                return Err(invalid_reply());
            }
            drop(input);
            let receipt = shared_line(&mut output)?;
            if receipt == b"consumer-incomplete\n" {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "shared buffer consumer fence incomplete",
                ));
            }
            if receipt != format!("retired {last_ready}\n").as_bytes()
                || !output.fill_buf()?.is_empty()
            {
                return Err(invalid_reply());
            }
            Ok(())
        },
    );
    if let Some(pool) = pool {
        if result.is_ok() || !published {
            pool.release(charged);
        }
    }
    result
}

fn parse_restored(line: &[u8], ready: u64, size: usize) -> io::Result<u64> {
    if line == format!("restored {ready} {size}\n").as_bytes() {
        Ok(ready)
    } else {
        Err(invalid_reply())
    }
}

pub struct SharedAllocation {
    pub allocation_bytes: u64,
    pub local_budget: u64,
    pub local_usage: u64,
    pub debug_layer: bool,
    pub ready: u64,
}

/// A VUMA-owned shader buffer kept alive between independent client calls.
/// The shared names remain valid until confirmed retirement or worker failure.
/// Dropping the handle requests retirement in the background. Use
/// `retire` to wait for the result.
pub struct PersistentSharedBuffer {
    commands: std::sync::mpsc::Sender<MigrationAction>,
    events: std::sync::mpsc::Receiver<u64>,
    thread: Option<std::thread::JoinHandle<io::Result<()>>>,
    ready: u64,
}

impl PersistentSharedBuffer {
    /// Open a buffer under the pool cap. The consumer must return it to COMMON,
    /// signal the consumer fence to the reported value, and release imports
    /// before requesting another handoff or retiring it.
    pub fn open(
        pool: std::sync::Arc<SharedAllocationPool>,
        worker: &Path,
        names: [&str; 3],
        local_cap: u64,
        initial: &[u8],
    ) -> io::Result<Self> {
        let [resource, producer, consumer] = names;
        validate_write_handoff(resource, producer, consumer, 1)?;
        if !(PAYLOAD_BYTES..=1024 * 1024).contains(&initial.len()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "persistent buffer requires a 4 KiB to 1 MiB initial payload",
            ));
        }
        let worker = worker.to_owned();
        let names = names.map(str::to_owned);
        let initial = initial.to_vec();
        let (commands, receive_commands) = std::sync::mpsc::channel();
        let (send_events, events) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new().spawn(move || {
            let progress = AtomicU64::new(0);
            let callback_progress = &progress;
            migrate_shared(
                &worker,
                names.each_ref().map(String::as_str),
                local_cap,
                &initial,
                0,
                Some(MigrationPool {
                    pool: &pool,
                    access: MigrationAccess::ShaderWrite,
                    progress: Some(&progress),
                }),
                move |event| {
                    let ready = match event {
                        SharedMigration::Ready(allocation) => allocation.ready,
                        SharedMigration::Restored { ready } => ready,
                        SharedMigration::Evicted { .. } => return Err(invalid_reply()),
                    };
                    send_events.send(ready).map_err(|_| invalid_reply())?;
                    loop {
                        match receive_commands.recv_timeout(std::time::Duration::from_secs(5)) {
                            Ok(action) => return Ok(action),
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                                callback_progress.fetch_add(1, Ordering::Relaxed);
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                                return Ok(MigrationAction::RetireResident);
                            }
                        }
                    }
                },
            )
        })?;
        match events.recv() {
            Ok(ready) => Ok(Self {
                commands,
                events,
                thread: Some(thread),
                ready,
            }),
            Err(_) => match thread.join() {
                Ok(Err(error)) => Err(error),
                _ => Err(invalid_reply()),
            },
        }
    }

    pub fn ready(&self) -> u64 {
        self.ready
    }

    /// Publish the next handoff after the previous consumer fence completed.
    pub fn reuse(&mut self) -> io::Result<u64> {
        if self.commands.send(MigrationAction::ReuseResident).is_err() {
            return self.worker_result().and(Err(invalid_reply()));
        }
        self.ready = match self.events.recv() {
            Ok(ready) => ready,
            Err(_) => return self.worker_result().and(Err(invalid_reply())),
        };
        Ok(self.ready)
    }

    /// Retire the buffer after the consumer fence has completed.
    pub fn retire(mut self) -> io::Result<()> {
        let sent = self.commands.send(MigrationAction::RetireResident).is_ok();
        let result = self.worker_result();
        if !sent && result.is_ok() {
            return Err(invalid_reply());
        }
        result
    }

    fn worker_result(&mut self) -> io::Result<()> {
        self.thread
            .take()
            .ok_or_else(invalid_reply)?
            .join()
            .map_err(|_| io::Error::other("persistent buffer thread failed"))?
    }
}

/// Allocate, seed, and share a VUMA-owned 4 KiB D3D12 buffer. Access lasts
/// for the callback. The client must finish GPU use and release all imported
/// references before returning. A local cap or DXGI budget denial returns
/// WouldBlock without invoking the callback.
pub fn with_allocated_shared_buffer<T: Send>(
    worker: &Path,
    resource: &str,
    fence: &str,
    local_cap: u64,
    initial: &[u8; PAYLOAD_BYTES],
    use_buffer: impl FnOnce(&SharedAllocation) -> io::Result<T> + Send,
) -> io::Result<T> {
    allocate_shared(
        worker,
        resource,
        fence,
        AllocationOptions::default(),
        local_cap,
        initial,
        use_buffer,
    )?
    .into_result()
}

/// Allocate a shared buffer of 4 KiB to 1 MiB with a separate fence the consumer must advance
/// to 1 after its GPU work completes. A missing signal prevents confirmed
/// retirement. Clients must still release their references before returning.
pub fn with_fenced_shared_buffer<T: Send>(
    worker: &Path,
    resource: &str,
    fence: &str,
    consumer_fence: &str,
    local_cap: u64,
    initial: &[u8],
    use_buffer: impl FnOnce(&SharedAllocation) -> io::Result<T> + Send,
) -> io::Result<T> {
    allocate_shared(
        worker,
        resource,
        fence,
        AllocationOptions {
            consumer_fence: Some(consumer_fence),
            unordered_access: false,
        },
        local_cap,
        initial,
        use_buffer,
    )?
    .into_result()
}

/// Allocate a shared buffer that a same-adapter D3D12 consumer can bind as
/// unordered-access shader memory. The consumer must return it to COMMON and
/// signal the consumer fence after completing its GPU work.
pub fn with_fenced_shared_uav_buffer<T: Send>(
    worker: &Path,
    resource: &str,
    fence: &str,
    consumer_fence: &str,
    local_cap: u64,
    initial: &[u8],
    use_buffer: impl FnOnce(&SharedAllocation) -> io::Result<T> + Send,
) -> io::Result<T> {
    allocate_shared(
        worker,
        resource,
        fence,
        AllocationOptions {
            consumer_fence: Some(consumer_fence),
            unordered_access: true,
        },
        local_cap,
        initial,
        use_buffer,
    )?
    .into_result()
}

/// Aggregate local-memory cap for concurrent, fenced VUMA allocations.
pub struct SharedAllocationPool {
    budget: Mutex<PoolBudget>,
}

struct PoolBudget {
    cap: u64,
    used: u64,
}

/// A consistent snapshot of the pool's admission limit and outstanding charges.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SharedPoolBudget {
    pub cap: u64,
    pub used: u64,
    pub available: u64,
}

/// Keeps one named placed-resource heap alive between runtime calls.
/// Clients must finish GPU access, signal the consumer fence to 1, and
/// release their placed resources and heap imports before closing.
pub struct PersistentPlacedHeap {
    lifetime: Arc<mpsc::Sender<HeapRequest>>,
    thread: std::thread::JoinHandle<io::Result<()>>,
    pub bytes: u64,
    pub debug_layer: bool,
}

enum HeapRequest {
    Retirement(mpsc::Sender<io::Result<bool>>),
    BufferPlacement(usize, mpsc::Sender<io::Result<PlacementInfo>>),
    FenceValue(mpsc::Sender<io::Result<u64>>),
}

/// Checks a live heap's consumer fence without asking the owner to exit.
#[derive(Clone)]
pub struct HeapRetirementProbe {
    owner: Weak<mpsc::Sender<HeapRequest>>,
}

impl HeapRetirementProbe {
    pub fn is_ready(&self) -> io::Result<bool> {
        let (reply, result) = mpsc::channel();
        self.owner
            .upgrade()
            .ok_or_else(invalid_reply)?
            .send(HeapRequest::Retirement(reply))
            .map_err(|_| invalid_reply())?;
        result.recv().map_err(|_| invalid_reply())?
    }
}

/// Non-overlapping offsets in the order of the requested resources.
pub struct MixedHeapLayout {
    pub buffer_offsets: Vec<u64>,
    pub texture_offsets: Vec<u64>,
    pub bytes: u64,
}

/// A persistent buffer heap whose placements are assigned as requests arrive.
/// The runtime may keep earlier buffers live while adding new ones.
pub struct PlacedBufferArena {
    lease: PersistentPlacedHeap,
    ranges: BTreeMap<u64, ArenaRange>,
    reserved: u64,
    pending_releases: u64,
    reusable: bool,
    last_reserved_fence: u64,
}

/// Queue the final arena signal to this value after releasing all resources.
pub const BUFFER_ARENA_FINAL_FENCE: u64 = u64::MAX - 1;
static NEXT_ARENA_BUFFER_ID: AtomicU64 = AtomicU64::new(1);

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ArenaBuffer {
    pub offset: u64,
    id: u64,
}

struct ArenaRange {
    bytes: u64,
    id: u64,
    fence_at_placement: u64,
    retirement_fence: Option<u64>,
    queued_for_release: bool,
}

impl PlacedBufferArena {
    pub fn open(
        pool: Arc<SharedAllocationPool>,
        worker: &Path,
        names: [&str; 2],
        bytes: u64,
        cap: u64,
    ) -> io::Result<Self> {
        Self::open_kind(pool, worker, names, bytes, cap, false)
    }

    /// Open an arena with an increasing consumer fence for individual buffers.
    /// Use BUFFER_ARENA_FINAL_FENCE only for whole-heap retirement.
    pub fn open_reusable(
        pool: Arc<SharedAllocationPool>,
        worker: &Path,
        names: [&str; 2],
        bytes: u64,
        cap: u64,
    ) -> io::Result<Self> {
        Self::open_kind(pool, worker, names, bytes, cap, true)
    }

    fn open_kind(
        pool: Arc<SharedAllocationPool>,
        worker: &Path,
        names: [&str; 2],
        bytes: u64,
        cap: u64,
        reusable: bool,
    ) -> io::Result<Self> {
        validate_handoff(names[0], names[1], 1)?;
        if bytes == 0 || !bytes.is_multiple_of(64 * 1024) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a nonzero 64 KiB-aligned heap size",
            ));
        }
        check_heap_cap(bytes, cap)?;
        let command = if reusable {
            "--allocate-buffer-arena"
        } else {
            "--allocate-heap"
        };
        Ok(Self {
            lease: PersistentPlacedHeap::start(pool, worker, names, command, bytes, cap)?,
            ranges: BTreeMap::new(),
            reserved: 0,
            pending_releases: 0,
            reusable,
            last_reserved_fence: 0,
        })
    }

    /// Reserve a non-overlapping offset for a buffer with no resource flags.
    /// A failed reservation leaves existing offsets and capacity unchanged.
    pub fn place_buffer(&mut self, width: usize) -> io::Result<u64> {
        if self.reusable {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "reusable arena requires a tracked allocation",
            ));
        }
        Ok(self.place_range(width, 0)?.offset)
    }

    /// Place a buffer whose range can later be returned independently.
    pub fn place_tracked_buffer(&mut self, width: usize) -> io::Result<ArenaBuffer> {
        validate_placed_buffer_width(width)?;
        if !self.reusable {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "arena does not track individual retirement",
            ));
        }
        let observed = self.lease.fence_value()?;
        if observed >= BUFFER_ARENA_FINAL_FENCE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "arena already signaled final retirement",
            ));
        }
        self.collect_observed_ranges(observed);
        self.place_range(width, observed)
    }

    fn place_range(&mut self, width: usize, fence_at_placement: u64) -> io::Result<ArenaBuffer> {
        validate_placed_buffer_width(width)?;
        if u64::try_from(width).unwrap_or(u64::MAX) > self.available_bytes() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "placed buffer arena is full",
            ));
        }
        let info = self.lease.buffer_placement(width)?;
        let offset = if self.reusable {
            available_arena_offset(&self.ranges, &info)?
        } else {
            let end = self
                .ranges
                .last_key_value()
                .map_or(0, |(&offset, range)| offset + range.bytes);
            info.align_offset(end)?
        };
        if info.end_at(offset)? > self.lease.bytes {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "no aligned range in placed buffer arena",
            ));
        }
        let id = NEXT_ARENA_BUFFER_ID
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| invalid_placement_offset())?;
        self.ranges.insert(
            offset,
            ArenaRange {
                bytes: info.bytes,
                id,
                fence_at_placement,
                retirement_fence: None,
                queued_for_release: false,
            },
        );
        self.reserved += info.bytes;
        Ok(ArenaBuffer { offset, id })
    }

    /// Assign a monotonic retirement signal to this buffer. Repeat calls
    /// return the same value. Submit the assigned signals in order.
    pub fn reserve_buffer_fence(&mut self, buffer: ArenaBuffer) -> io::Result<u64> {
        let range = self
            .ranges
            .get_mut(&buffer.offset)
            .filter(|range| range.id == buffer.id && self.reusable)
            .ok_or_else(invalid_placement_offset)?;
        if let Some(value) = range.retirement_fence {
            return Ok(value);
        }
        let observed = self.lease.fence_value()?;
        let next = observed
            .max(range.fence_at_placement)
            .max(self.last_reserved_fence)
            .checked_add(1)
            .filter(|&value| value < BUFFER_ARENA_FINAL_FENCE)
            .ok_or_else(|| io::Error::other("arena retirement fence timeline exhausted"))?;
        self.last_reserved_fence = next;
        range.retirement_fence = Some(next);
        Ok(next)
    }

    /// Mark a buffer for collection after its references have been released
    /// and its VUMA-assigned signal has been queued.
    pub fn defer_buffer_release(&mut self, buffer: ArenaBuffer) -> io::Result<()> {
        let range = self
            .ranges
            .get_mut(&buffer.offset)
            .filter(|range| range.id == buffer.id && range.retirement_fence.is_some())
            .ok_or_else(invalid_placement_offset)?;
        if !range.queued_for_release {
            range.queued_for_release = true;
            self.pending_releases += 1;
        }
        Ok(())
    }

    /// Return all deferred ranges covered by one observed consumer fence value.
    pub fn collect_completed_buffers(&mut self) -> io::Result<u64> {
        if self.pending_releases == 0 {
            return Ok(0);
        }
        let observed = self.lease.fence_value()?;
        if observed >= BUFFER_ARENA_FINAL_FENCE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "arena already signaled final retirement",
            ));
        }
        Ok(self.collect_observed_ranges(observed))
    }

    fn collect_observed_ranges(&mut self, observed: u64) -> u64 {
        if self.pending_releases == 0 {
            return 0;
        }
        let (count, bytes) = collect_arena_ranges(&mut self.ranges, observed);
        self.reserved -= bytes;
        self.pending_releases -= count;
        count
    }

    /// Return a tracked range after releasing all references and ordering all
    /// GPU use before the supplied signal. The caller must sequence alias
    /// accesses when creating a resource over a previously occupied range.
    pub fn release_buffer(&mut self, buffer: ArenaBuffer, completed_at: u64) -> io::Result<()> {
        let range = self
            .ranges
            .get(&buffer.offset)
            .filter(|range| range.id == buffer.id)
            .ok_or_else(invalid_placement_offset)?;
        if !self.reusable
            || completed_at <= range.fence_at_placement
            || completed_at >= BUFFER_ARENA_FINAL_FENCE
            || range
                .retirement_fence
                .is_some_and(|assigned| assigned != completed_at)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid arena completion fence",
            ));
        }
        let observed = self.lease.fence_value()?;
        if observed >= BUFFER_ARENA_FINAL_FENCE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "arena already signaled final retirement",
            ));
        }
        if observed < completed_at {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "arena buffer is still in use",
            ));
        }
        self.reserved -= range.bytes;
        self.pending_releases -= u64::from(range.queued_for_release);
        self.ranges.remove(&buffer.offset);
        Ok(())
    }

    /// Unassigned bytes before alignment and allocation padding for the next buffer.
    pub fn available_bytes(&self) -> u64 {
        self.lease.bytes - self.reserved
    }

    pub fn retirement_probe(&self) -> HeapRetirementProbe {
        self.lease.retirement_probe()
    }

    /// Retire the whole heap after all buffers are released and the consumer
    /// fence reaches 1 for a linear arena or BUFFER_ARENA_FINAL_FENCE for a
    /// reusable arena. Unconfirmed retirement retains the budget charge.
    pub fn retire(self) -> io::Result<()> {
        self.lease.retire()
    }
}

fn collect_arena_ranges(ranges: &mut BTreeMap<u64, ArenaRange>, observed: u64) -> (u64, u64) {
    let mut count = 0;
    let mut bytes = 0;
    ranges.retain(|_, range| {
        if range.queued_for_release
            && range
                .retirement_fence
                .is_some_and(|target| target <= observed)
        {
            count += 1;
            bytes += range.bytes;
            false
        } else {
            true
        }
    });
    (count, bytes)
}

fn available_arena_offset(
    ranges: &BTreeMap<u64, ArenaRange>,
    info: &PlacementInfo,
) -> io::Result<u64> {
    let mut start = 0;
    for (&next, range) in ranges {
        let candidate = info.align_offset(start)?;
        if info.end_at(candidate)? <= next {
            return Ok(candidate);
        }
        start = next + range.bytes;
    }
    info.align_offset(start)
}

impl PersistentPlacedHeap {
    pub fn open(
        pool: std::sync::Arc<SharedAllocationPool>,
        worker: &Path,
        names: [&str; 2],
        placements: &[(u64, usize)],
        cap: u64,
    ) -> io::Result<Self> {
        Self::open_layout(pool, worker, names, placements, &[], cap)
    }

    /// Keep a named Tier 2 heap alive across calls for buffers and RGBA8 textures.
    pub fn open_mixed(
        pool: std::sync::Arc<SharedAllocationPool>,
        worker: &Path,
        names: [&str; 2],
        buffers: &[(u64, usize)],
        textures: &[(u64, [u32; 2])],
        cap: u64,
    ) -> io::Result<Self> {
        if textures.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "missing placed textures",
            ));
        }
        Self::open_layout(pool, worker, names, buffers, textures, cap)
    }

    /// Assign offsets and keep the resulting mixed heap alive across submissions.
    pub fn open_packed_mixed(
        pool: std::sync::Arc<SharedAllocationPool>,
        worker: &Path,
        names: [&str; 2],
        buffers: &[usize],
        textures: &[[u32; 2]],
        cap: u64,
    ) -> io::Result<(Self, MixedHeapLayout)> {
        validate_handoff(names[0], names[1], 1)?;
        let admission_cap = cap.min(pool.budget_snapshot().available);
        let layout = plan_packed_mixed_heap(worker, buffers, textures, admission_cap)?;
        let command = if textures.is_empty() {
            "--allocate-heap"
        } else if buffers.is_empty() {
            "--allocate-texture-heap"
        } else {
            "--allocate-mixed-heap"
        };
        let lease = Self::start(pool, worker, names, command, layout.bytes, cap)?;
        Ok((lease, layout))
    }

    fn open_layout(
        pool: std::sync::Arc<SharedAllocationPool>,
        worker: &Path,
        names: [&str; 2],
        buffers: &[(u64, usize)],
        textures: &[(u64, [u32; 2])],
        cap: u64,
    ) -> io::Result<Self> {
        validate_handoff(names[0], names[1], 1)?;
        let (command, bytes) = if textures.is_empty() {
            (
                "--allocate-heap",
                plan_placed_buffer_heap(worker, buffers, cap)?,
            )
        } else {
            (
                "--allocate-mixed-heap",
                plan_placed_mixed_heap(worker, buffers, textures, cap)?,
            )
        };
        Self::start(pool, worker, names, command, bytes, cap)
    }

    fn start(
        pool: std::sync::Arc<SharedAllocationPool>,
        worker: &Path,
        names: [&str; 2],
        command: &'static str,
        bytes: u64,
        cap: u64,
    ) -> io::Result<Self> {
        let worker = worker.to_owned();
        let [heap, consumer] = names.map(str::to_owned);
        let (lifetime, requests) = mpsc::channel::<HeapRequest>();
        let (published, receipt) = mpsc::channel();
        let thread = std::thread::Builder::new().spawn(move || {
            let progress = AtomicU64::new(0);
            let callback_progress = &progress;
            pool.with_placed_heap(
                &worker,
                [
                    command,
                    &bytes.to_string(),
                    &cap.to_string(),
                    &heap,
                    &consumer,
                ],
                bytes,
                Some(&progress),
                move |bytes, debug, input, output| {
                    published
                        .send((bytes, debug))
                        .map_err(|_| invalid_reply())?;
                    loop {
                        match requests.recv_timeout(std::time::Duration::from_secs(5)) {
                            Ok(HeapRequest::Retirement(reply)) => {
                                input.write_all(b"P")?;
                                let response = match shared_line(output)?.as_slice() {
                                    b"ready\n" => Ok(true),
                                    b"pending\n" => Ok(false),
                                    b"invalid-fence\n" => {
                                        Err(io::Error::other("invalid heap retirement fence"))
                                    }
                                    _ => return Err(invalid_reply()),
                                };
                                let _ = reply.send(response);
                            }
                            Ok(HeapRequest::BufferPlacement(width, reply)) => {
                                writeln!(input, "B{width}")?;
                                let info =
                                    parse_placement_info(&shared_line(output)?, width as u64);
                                let _ = reply.send(info);
                            }
                            Ok(HeapRequest::FenceValue(reply)) => {
                                input.write_all(b"F")?;
                                let line = shared_line(output)?;
                                let value = std::str::from_utf8(&line)
                                    .ok()
                                    .and_then(|line| line.strip_suffix('\n'))
                                    .and_then(|line| line.parse::<u64>().ok())
                                    .filter(|&value| value != u64::MAX)
                                    .ok_or_else(invalid_reply);
                                let _ = reply.send(value);
                            }
                            Err(mpsc::RecvTimeoutError::Timeout) => {}
                            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                        }
                        callback_progress.fetch_add(1, Ordering::Relaxed);
                    }
                },
            )
        })?;
        match receipt.recv() {
            Ok((bytes, debug_layer)) => Ok(Self {
                lifetime: Arc::new(lifetime),
                thread,
                bytes,
                debug_layer,
            }),
            Err(_) => match thread.join() {
                Ok(Err(error)) => Err(error),
                _ => Err(invalid_reply()),
            },
        }
    }

    pub fn retirement_probe(&self) -> HeapRetirementProbe {
        HeapRetirementProbe {
            owner: Arc::downgrade(&self.lifetime),
        }
    }

    fn buffer_placement(&self, width: usize) -> io::Result<PlacementInfo> {
        let (reply, result) = mpsc::channel();
        self.lifetime
            .send(HeapRequest::BufferPlacement(width, reply))
            .map_err(|_| invalid_reply())?;
        result.recv().map_err(|_| invalid_reply())?
    }

    fn fence_value(&self) -> io::Result<u64> {
        let (reply, result) = mpsc::channel();
        self.lifetime
            .send(HeapRequest::FenceValue(reply))
            .map_err(|_| invalid_reply())?;
        result.recv().map_err(|_| invalid_reply())?
    }

    /// Request retirement and wait for confirmation. A missing GPU signal
    /// retains the allocation charge. Dropping the handle checks in the background.
    pub fn retire(self) -> io::Result<()> {
        drop(self.lifetime);
        self.thread
            .join()
            .map_err(|_| io::Error::other("placed heap thread failed"))?
    }
}

impl SharedAllocationPool {
    /// Allocate a named buffer-only heap for a checked placement plan.
    /// The client must sequence overlapping accesses, finish GPU work,
    /// release all imports, and signal the consumer fence to 1.
    pub fn with_placed_buffer_heap<T: Send>(
        &self,
        worker: &Path,
        names: [&str; 2],
        placements: &[(u64, usize)],
        cap: u64,
        use_heap: impl FnOnce(u64, bool) -> io::Result<T> + Send,
    ) -> io::Result<T> {
        let [heap, consumer] = names;
        validate_handoff(heap, consumer, 1)?;
        let bytes = plan_placed_buffer_heap(worker, placements, cap)?;
        self.with_placed_heap(
            worker,
            [
                "--allocate-heap",
                &bytes.to_string(),
                &cap.to_string(),
                heap,
                consumer,
            ],
            bytes,
            None,
            |bytes, debug, _, _| use_heap(bytes, debug),
        )
    }

    /// Allocate a Tier 2 heap for placed buffers and single-mip RGBA8 textures.
    /// The client must sequence aliases, release imports, and signal the
    /// consumer fence to 1 after the GPU finishes accessing the heap.
    pub fn with_placed_mixed_heap<T: Send>(
        &self,
        worker: &Path,
        names: [&str; 2],
        buffers: &[(u64, usize)],
        textures: &[(u64, [u32; 2])],
        cap: u64,
        use_heap: impl FnOnce(u64, bool) -> io::Result<T> + Send,
    ) -> io::Result<T> {
        let [heap, consumer] = names;
        validate_handoff(heap, consumer, 1)?;
        let bytes = plan_placed_mixed_heap(worker, buffers, textures, cap)?;
        self.with_placed_heap(
            worker,
            [
                "--allocate-mixed-heap",
                &bytes.to_string(),
                &cap.to_string(),
                heap,
                consumer,
            ],
            bytes,
            None,
            |bytes, debug, _, _| use_heap(bytes, debug),
        )
    }

    fn with_placed_heap<T: Send>(
        &self,
        worker: &Path,
        args: [&str; 5],
        bytes: u64,
        progress: Option<&AtomicU64>,
        use_heap: impl FnOnce(u64, bool, &mut ChildStdin, &mut BufReader<ChildStdout>) -> io::Result<T>
            + Send,
    ) -> io::Result<T> {
        self.reserve(bytes)?;
        let mut published = false;
        let result =
            run_worker_conversation_with_progress(worker, args, progress, |mut input, output| {
                let mut reader = BufReader::new(output);
                if shared_line(&mut reader)? != b"VUMA-SHARED-HEAP/1\n" {
                    return Err(invalid_reply());
                }
                let receipt = shared_line(&mut reader)?;
                if receipt == b"unsupported\n" {
                    return Err(mixed_heap_unsupported());
                }
                if receipt == b"denied\n" {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "shared heap exceeds the GPU budget",
                    ));
                }
                let debug = if receipt == format!("{bytes} 1\n").as_bytes() {
                    true
                } else if receipt == format!("{bytes} 0\n").as_bytes() {
                    false
                } else {
                    return Err(invalid_reply());
                };
                published = true;
                let callback = use_heap(bytes, debug, &mut input, &mut reader);
                drop(input);
                verify_retirement(&shared_line(&mut reader)?)?;
                if !reader.fill_buf()?.is_empty() {
                    return Err(invalid_reply());
                }
                Ok(callback)
            });
        if result.is_ok() || !published {
            self.release(bytes);
        }
        result?
    }

    pub fn new(local_cap: u64) -> Self {
        Self {
            budget: Mutex::new(PoolBudget {
                cap: local_cap,
                used: 0,
            }),
        }
    }

    /// Change the cap for new reservations. Existing charges stay valid,
    /// including when usage already exceeds the new cap.
    pub fn set_cap(&self, cap: u64) {
        self.budget
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cap = cap;
    }

    /// Bytes reserved for pending admissions, active allocations or
    /// allocations whose retirement could not be confirmed.
    pub fn used_bytes(&self) -> u64 {
        self.budget_snapshot().used
    }

    /// Available bytes are advisory. Each allocation still checks admission.
    pub fn budget_snapshot(&self) -> SharedPoolBudget {
        let budget = self
            .budget
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        SharedPoolBudget {
            cap: budget.cap,
            used: budget.used,
            available: budget.cap.saturating_sub(budget.used),
        }
    }

    /// Reserve up to `allocation_cap` bytes before starting a worker. Charge
    /// the actual allocation once admitted. The charge is released only
    /// when retirement is confirmed or the allocation was never published.
    pub fn with_buffer<T: Send>(
        &self,
        worker: &Path,
        names: [&str; 3],
        allocation_cap: u64,
        initial: &[u8],
        use_buffer: impl FnOnce(&SharedAllocation) -> io::Result<T> + Send,
    ) -> io::Result<T> {
        self.with_buffer_kind(worker, names, allocation_cap, initial, false, use_buffer)
    }

    /// Allocate shared shader-writable memory under the same aggregate cap.
    pub fn with_uav_buffer<T: Send>(
        &self,
        worker: &Path,
        names: [&str; 3],
        allocation_cap: u64,
        initial: &[u8],
        use_buffer: impl FnOnce(&SharedAllocation) -> io::Result<T> + Send,
    ) -> io::Result<T> {
        self.with_buffer_kind(worker, names, allocation_cap, initial, true, use_buffer)
    }

    /// Share the pool's cap with other buffers, releasing the charge only
    /// after confirmed eviction and reserving it again before restoration.
    /// A failed restoration admission ends the cycle with WouldBlock.
    pub fn migrate_buffer(
        &self,
        worker: &Path,
        names: [&str; 3],
        allocation_cap: u64,
        initial: &[u8],
        cycles: u8,
        mut step: impl FnMut(SharedMigration<'_>) -> io::Result<()> + Send,
    ) -> io::Result<()> {
        self.control_migration(worker, names, allocation_cap, initial, cycles, |event| {
            step(event).map(|()| MigrationAction::Continue)
        })
    }

    /// Drive the same migration with the option to retire directly from an
    /// evicted state. No resident bytes are reserved for that retirement.
    pub fn control_migration(
        &self,
        worker: &Path,
        names: [&str; 3],
        allocation_cap: u64,
        initial: &[u8],
        cycles: u8,
        step: impl FnMut(SharedMigration<'_>) -> io::Result<MigrationAction> + Send,
    ) -> io::Result<()> {
        migrate_shared(
            worker,
            names,
            allocation_cap,
            initial,
            cycles,
            Some(MigrationPool {
                pool: self,
                access: MigrationAccess::ReadOnly,
                progress: None,
            }),
            step,
        )
    }

    fn with_buffer_kind<T: Send>(
        &self,
        worker: &Path,
        names: [&str; 3],
        allocation_cap: u64,
        initial: &[u8],
        unordered_access: bool,
        use_buffer: impl FnOnce(&SharedAllocation) -> io::Result<T> + Send,
    ) -> io::Result<T> {
        self.reserve(allocation_cap)?;
        let mut charged = allocation_cap;
        let mut published = false;
        let [resource, producer, consumer] = names;
        let result = allocate_shared(
            worker,
            resource,
            producer,
            AllocationOptions {
                consumer_fence: Some(consumer),
                unordered_access,
            },
            allocation_cap,
            initial,
            |allocation| {
                self.release(charged - allocation.allocation_bytes);
                charged = allocation.allocation_bytes;
                published = true;
                use_buffer(allocation)
            },
        );
        if !published
            || result
                .as_ref()
                .is_ok_and(|outcome| outcome.retirement.is_ok())
        {
            self.release(charged);
        }
        result?.into_result()
    }

    fn reserve(&self, bytes: u64) -> io::Result<()> {
        let mut budget = self
            .budget
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        budget.used = budget
            .used
            .checked_add(bytes)
            .filter(|&next| next <= budget.cap)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "shared allocation pool budget unavailable",
                )
            })?;
        Ok(())
    }

    fn release(&self, bytes: u64) {
        let mut budget = self
            .budget
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        budget.used = budget
            .used
            .checked_sub(bytes)
            .expect("release exceeds the reserved budget");
    }
}

/// Description of a shared allocation managed by the two-buffer scheduler.
pub struct SharedBufferRequest<'a> {
    pub names: [&'a str; 3],
    pub initial: &'a [u8],
}

/// Serve requests for two immutable shared buffers under a one-buffer cap.
pub fn run_budgeted_pair(
    worker: &Path,
    cap: u64,
    buffers: [SharedBufferRequest<'_>; 2],
    slots: &[usize],
    use_buffer: impl FnMut(usize, u64) -> io::Result<()>,
) -> io::Result<()> {
    run_budgeted_buffers(worker, cap, &buffers, slots, use_buffer)
}

/// Serve ordered requests for up to eight immutable shared buffers.
pub fn run_budgeted_buffers(
    worker: &Path,
    cap: u64,
    buffers: &[SharedBufferRequest<'_>],
    slots: &[usize],
    use_buffer: impl FnMut(usize, u64) -> io::Result<()>,
) -> io::Result<()> {
    run_resident_buffers(worker, cap, buffers, slots, use_buffer).map(|_| ())
}

/// A confirmed eviction performed to admit a workload request.
#[derive(Debug, PartialEq, Eq)]
pub struct SharedEviction {
    pub request: usize,
    pub slot: usize,
}

/// Keep shared allocations resident while the common cap has room. On a
/// miss, evict the least recently used buffers needed to fit the request.
/// The callback must finish GPU work, signal the fence, and close imports.
pub fn run_resident_buffers(
    worker: &Path,
    cap: u64,
    buffers: &[SharedBufferRequest<'_>],
    slots: &[usize],
    use_buffer: impl FnMut(usize, u64) -> io::Result<()>,
) -> io::Result<Vec<SharedEviction>> {
    schedule_shared_buffers(
        worker,
        cap,
        buffers,
        slots,
        MigrationAccess::ReadOnly,
        use_buffer,
    )
}

/// Schedule copy-writable buffers. VUMA snapshots each completed payload
/// before eviction and checks those bytes after restoration. Consumers must
/// return the buffer to COMMON state before signaling and closing imports.
pub fn run_writable_resident_buffers(
    worker: &Path,
    cap: u64,
    buffers: &[SharedBufferRequest<'_>],
    slots: &[usize],
    use_buffer: impl FnMut(usize, u64) -> io::Result<()>,
) -> io::Result<Vec<SharedEviction>> {
    schedule_shared_buffers(
        worker,
        cap,
        buffers,
        slots,
        MigrationAccess::CopyWrite,
        use_buffer,
    )
}

/// Schedule buffers that clients can bind as UAVs. The same completion
/// and COMMON-state handoff contract as copy-writable buffers applies.
pub fn run_shader_resident_buffers(
    worker: &Path,
    cap: u64,
    buffers: &[SharedBufferRequest<'_>],
    slots: &[usize],
    use_buffer: impl FnMut(usize, u64) -> io::Result<()>,
) -> io::Result<Vec<SharedEviction>> {
    schedule_shared_buffers(
        worker,
        cap,
        buffers,
        slots,
        MigrationAccess::ShaderWrite,
        use_buffer,
    )
}

/// Drive a shader-writable session from live requests. Return None to retire
/// all allocations. Each request must complete within the worker idle timeout.
/// Every descriptor is checked before invoking either callback. Use distinct
/// resource and fence names across the whole session, not just within a slot.
pub fn run_live_shader_residency(
    worker: &Path,
    cap: u64,
    buffers: &[SharedBufferRequest<'_>],
    mut next_slot: impl FnMut() -> io::Result<Option<usize>>,
    mut use_buffer: impl FnMut(usize, u64) -> io::Result<()>,
    on_evict: impl FnMut(SharedEviction),
) -> io::Result<()> {
    schedule_shared_source(
        worker,
        cap,
        buffers,
        MigrationAccess::ShaderWrite,
        || Ok(next_slot()?.map(|slot| [slot])),
        |group| use_buffer(group[0].slot, group[0].ready),
        on_evict,
    )
}

/// One buffer in a group handed to a shader workload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedGroupMember {
    pub slot: usize,
    pub ready: u64,
}

/// Admit all buffers for one dispatch before invoking the consumer, in the
/// supplied slot order. Requests contain distinct slots. The consumer must
/// finish GPU use, transition every buffer to COMMON, signal each matching
/// consumer fence, and release all imports before returning success.
pub fn run_live_shader_groups(
    worker: &Path,
    cap: u64,
    buffers: &[SharedBufferRequest<'_>],
    next_group: impl FnMut() -> io::Result<Option<Vec<usize>>>,
    use_group: impl FnMut(&[SharedGroupMember]) -> io::Result<()>,
    on_evict: impl FnMut(SharedEviction),
) -> io::Result<()> {
    schedule_shared_source(
        worker,
        cap,
        buffers,
        MigrationAccess::ShaderWrite,
        next_group,
        use_group,
        on_evict,
    )
}

fn schedule_shared_buffers(
    worker: &Path,
    cap: u64,
    buffers: &[SharedBufferRequest<'_>],
    slots: &[usize],
    access: MigrationAccess,
    mut use_buffer: impl FnMut(usize, u64) -> io::Result<()>,
) -> io::Result<Vec<SharedEviction>> {
    if !(1..=32).contains(&slots.len()) || slots.iter().any(|&slot| slot >= buffers.len()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected 1 to 32 valid buffer requests",
        ));
    }
    let mut slots = slots.iter().copied();
    let mut evictions = Vec::new();
    schedule_shared_source(
        worker,
        cap,
        buffers,
        access,
        || Ok(slots.next().map(|slot| [slot])),
        |group| use_buffer(group[0].slot, group[0].ready),
        |eviction| evictions.push(eviction),
    )?;
    Ok(evictions)
}

fn schedule_shared_source<G: AsRef<[usize]>>(
    worker: &Path,
    cap: u64,
    buffers: &[SharedBufferRequest<'_>],
    access: MigrationAccess,
    mut next_group: impl FnMut() -> io::Result<Option<G>>,
    mut use_group: impl FnMut(&[SharedGroupMember]) -> io::Result<()>,
    mut on_evict: impl FnMut(SharedEviction),
) -> io::Result<()> {
    use crate::residency::{admit, Admission, Resident};
    use std::{sync::mpsc, thread};

    if !(1..=8).contains(&buffers.len()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected 1 to 8 shared buffers",
        ));
    }

    let mut names = HashSet::with_capacity(buffers.len() * 3);
    for buffer in buffers {
        if !(PAYLOAD_BYTES..=1024 * 1024).contains(&buffer.initial.len()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "shared buffer requires a 4 KiB to 1 MiB initial payload",
            ));
        }
        for name in buffer.names {
            if !valid_name(name) || !names.insert(name) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid or repeated shared name in session descriptors",
                ));
            }
        }
    }

    let progress = AtomicU64::new(0);
    let pool = SharedAllocationPool::new(cap);
    thread::scope(|scope| {
        let start = |slot: usize, bytes: u64| {
            let buffer = &buffers[slot];
            let pool = &pool;
            let progress = &progress;
            let (events, receive) = mpsc::channel();
            let (send, commands) = mpsc::channel();
            let handle = scope.spawn(move || {
                migrate_shared(
                    worker,
                    buffer.names,
                    bytes,
                    buffer.initial,
                    0,
                    Some(MigrationPool {
                        pool,
                        access,
                        progress: Some(progress),
                    }),
                    move |event| {
                        let ready = match event {
                            SharedMigration::Ready(allocation) => Some(allocation.ready),
                            SharedMigration::Restored { ready } => Some(ready),
                            SharedMigration::Evicted { .. } => None,
                        };
                        events.send(ready).map_err(|_| invalid_reply())?;
                        commands.recv().map_err(|_| invalid_reply())
                    },
                )
            });
            (send, receive, handle)
        };

        type Session<'a> = (
            mpsc::Sender<MigrationAction>,
            mpsc::Receiver<Option<u64>>,
            thread::ScopedJoinHandle<'a, io::Result<()>>,
        );
        let mut sessions: Vec<Option<Session<'_>>> = (0..buffers.len()).map(|_| None).collect();
        let mut resident = vec![None; buffers.len()];
        let mut sizes = vec![None; buffers.len()];
        let result = (|| {
            let mut request = 0usize;
            let mut handoffs = Vec::with_capacity(buffers.len());
            while let Some(group) = next_group()? {
                let slots = group.as_ref();
                let mut requested = [false; 8];
                if slots.is_empty()
                    || slots.iter().any(|&slot| {
                        slot >= buffers.len() || std::mem::replace(&mut requested[slot], true)
                    })
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "expected distinct shared buffer slots",
                    ));
                }
                let mut demand = 0u64;
                for &slot in slots {
                    if sizes[slot].is_none() {
                        sizes[slot] = Some(probe_shared_allocation(
                            worker,
                            buffers[slot].initial.len(),
                            access,
                        )?);
                    }
                    if resident[slot].is_none() {
                        demand = demand
                            .checked_add(sizes[slot].ok_or_else(invalid_reply)?)
                            .ok_or_else(|| {
                                io::Error::new(
                                    io::ErrorKind::WouldBlock,
                                    "shared group size exceeds the residency cap",
                                )
                            })?;
                    }
                }
                let candidates: Vec<Resident> = resident
                    .iter()
                    .flatten()
                    .map(|existing: &Resident| Resident {
                        pinned: requested[existing.id as usize],
                        ..*existing
                    })
                    .collect();
                let Admission::Local { evict } = admit(cap, demand, request as u64, &candidates)
                else {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "shared group exceeds the residency cap",
                    ));
                };
                for victim in evict {
                    let victim = victim as usize;
                    let (send, events, _) = sessions[victim].as_ref().ok_or_else(invalid_reply)?;
                    send.send(MigrationAction::Continue)
                        .map_err(|_| invalid_reply())?;
                    if events.recv().map_err(|_| invalid_reply())?.is_some() {
                        return Err(invalid_reply());
                    }
                    resident[victim] = None;
                    progress.fetch_add(1, Ordering::Relaxed);
                    on_evict(SharedEviction {
                        request,
                        slot: victim,
                    });
                }

                handoffs.clear();
                for &slot in slots {
                    let bytes = sizes[slot].ok_or_else(invalid_reply)?;
                    let (_, events, _) = match &mut sessions[slot] {
                        Some(session) => {
                            let action = if resident[slot].is_some() {
                                MigrationAction::ReuseResident
                            } else {
                                MigrationAction::Continue
                            };
                            session.0.send(action).map_err(|_| invalid_reply())?;
                            session
                        }
                        vacant => vacant.insert(start(slot, bytes)),
                    };
                    let ready = events
                        .recv()
                        .map_err(|_| invalid_reply())?
                        .ok_or_else(invalid_reply)?;
                    handoffs.push(SharedGroupMember { slot, ready });
                    progress.fetch_add(1, Ordering::Relaxed);
                    resident[slot] = Some(Resident {
                        id: slot as u64,
                        bytes,
                        last_use: request as u64,
                        busy_until: request as u64,
                        pinned: false,
                    });
                }
                use_group(&handoffs)?;
                progress.fetch_add(1, Ordering::Relaxed);
                request += 1;
            }
            for (slot, session) in sessions.iter().enumerate() {
                if let Some((send, _, _)) = session {
                    let action = if resident[slot].is_some() {
                        MigrationAction::RetireResident
                    } else {
                        MigrationAction::RetireEvicted
                    };
                    send.send(action).map_err(|_| invalid_reply())?;
                }
            }
            Ok(())
        })();
        let mut workers = Ok(());
        for (send, events, handle) in sessions.into_iter().flatten() {
            drop(send);
            drop(events);
            workers = workers.and(handle.join().expect("migration worker"));
        }
        result.and(workers)
    })
}

pub(crate) fn shader_allocation_bytes(worker: &Path, size: usize) -> io::Result<u64> {
    probe_shared_allocation(worker, size, MigrationAccess::ShaderWrite)
}

pub(crate) fn staging_allocation_bytes(worker: &Path, size: usize) -> io::Result<u64> {
    probe_shared_allocation(worker, size, MigrationAccess::ReadOnly)
}

/// Plan a buffer-only D3D12 heap with caller-selected offsets and 4 KiB to
/// 64 MiB buffer widths. Overlapping ranges count once toward heap capacity.
/// The caller must sequence GPU access to aliases and confirm retirement.
pub fn plan_placed_buffer_heap(
    worker: &Path,
    placements: &[(u64, usize)],
    cap: u64,
) -> io::Result<u64> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid placed buffer layout");
    if placements.is_empty()
        || placements
            .iter()
            .any(|&(_, width)| !(PAYLOAD_BYTES..=64 * 1024 * 1024).contains(&width))
    {
        return Err(invalid());
    }
    let mut heap_size = 0;
    for &(offset, width) in placements {
        heap_size = heap_size.max(buffer_placement_info(worker, width)?.end_at(offset)?);
    }
    if heap_size > cap {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "placed buffer heap exceeds cap",
        ));
    }
    Ok(heap_size)
}

/// Plan one heap containing buffers and single-mip, non-render-target RGBA8
/// textures on a Tier 2 adapter. The caller supplies the offsets and must
/// sequence access and initialize overlapping resources appropriately.
pub fn plan_placed_mixed_heap(
    worker: &Path,
    buffers: &[(u64, usize)],
    textures: &[(u64, [u32; 2])],
    cap: u64,
) -> io::Result<u64> {
    if textures.is_empty()
        || textures
            .iter()
            .any(|&(_, dims)| dims.into_iter().any(|size| !(1..=16384).contains(&size)))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid placed texture layout",
        ));
    }
    let mut size = plan_placed_buffer_heap(worker, buffers, cap)?;
    for &(offset, [width, height]) in textures {
        size = size.max(rgba8_placement_info(worker, [width, height])?.end_at(offset)?);
        check_heap_cap(size, cap)?;
    }
    Ok(size)
}

/// Assign consecutive, aligned placements without aliasing. Buffers precede
/// textures, and offsets preserve the order of each input slice. Buffer
/// widths can range from 1 byte to 64 MiB.
pub fn plan_packed_mixed_heap(
    worker: &Path,
    buffers: &[usize],
    textures: &[[u32; 2]],
    cap: u64,
) -> io::Result<MixedHeapLayout> {
    if buffers
        .iter()
        .any(|width| !(1..=64 * 1024 * 1024).contains(width))
        || (buffers.is_empty() && textures.is_empty())
        || textures
            .iter()
            .flatten()
            .any(|size| !(1..=16384).contains(size))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid packed mixed heap layout",
        ));
    }
    // Non-overlapping resources need at least their logical byte widths.
    // A denied lower bound avoids launching a placement worker.
    let minimum = buffers
        .iter()
        .map(|&width| width as u64)
        .chain(
            textures
                .iter()
                .map(|&[width, height]| u64::from(width) * u64::from(height) * 4),
        )
        .fold(0u64, u64::saturating_add);
    check_heap_cap(minimum, cap)?;
    let (buffer_info, texture_info) = if buffers.len() <= 64 && textures.len() <= 64 {
        batch_mixed_placement_info(worker, buffers, textures)?
    } else if buffers.is_empty() {
        let mut info = Vec::with_capacity(textures.len());
        for chunk in textures.chunks(64) {
            info.extend(batch_mixed_placement_info(worker, &[], chunk)?.1);
        }
        (Vec::new(), info)
    } else {
        (
            buffers
                .iter()
                .map(|&width| buffer_placement_info(worker, width))
                .collect::<io::Result<_>>()?,
            textures
                .iter()
                .map(|&dims| rgba8_placement_info(worker, dims))
                .collect::<io::Result<_>>()?,
        )
    };
    let mut end = 0;
    let mut place = |info: PlacementInfo| {
        let offset = info.align_offset(end)?;
        end = info.end_at(offset)?;
        check_heap_cap(end, cap)?;
        Ok::<u64, io::Error>(offset)
    };
    let buffer_offsets = buffer_info
        .into_iter()
        .map(&mut place)
        .collect::<io::Result<_>>()?;
    let texture_offsets = texture_info
        .into_iter()
        .map(place)
        .collect::<io::Result<_>>()?;
    // The native worker creates heaps with D3D12's default 64 KiB alignment.
    let bytes = align_placement(end, 64 * 1024)?;
    check_heap_cap(bytes, cap)?;
    Ok(MixedHeapLayout {
        buffer_offsets,
        texture_offsets,
        bytes,
    })
}

fn batch_mixed_placement_info(
    worker: &Path,
    buffers: &[usize],
    textures: &[[u32; 2]],
) -> io::Result<(Vec<PlacementInfo>, Vec<PlacementInfo>)> {
    let mut args = vec![
        "--mixed-placement-info".to_owned(),
        buffers.len().to_string(),
        textures.len().to_string(),
    ];
    args.extend(buffers.iter().map(usize::to_string));
    args.extend(textures.iter().flatten().map(u32::to_string));
    let reply = run_worker(worker, args, &[])?;
    if reply == b"unsupported\n" {
        return Err(mixed_heap_unsupported());
    }

    let mut lines = reply.split_inclusive(|&byte| byte == b'\n');
    let mut parse =
        |minimum| parse_placement_info(lines.next().ok_or_else(invalid_reply)?, minimum);
    let buffer_info = buffers
        .iter()
        .map(|&width| parse(width as u64))
        .collect::<io::Result<_>>()?;
    let texture_info = textures
        .iter()
        .map(|&[width, height]| parse(u64::from(width) * u64::from(height) * 4))
        .collect::<io::Result<_>>()?;
    if lines.next().is_some() {
        return Err(invalid_reply());
    }
    Ok((buffer_info, texture_info))
}

fn check_heap_cap(bytes: u64, cap: u64) -> io::Result<()> {
    if bytes > cap {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "placed mixed heap exceeds cap",
        ));
    }
    Ok(())
}

fn buffer_placement_info(worker: &Path, width: usize) -> io::Result<PlacementInfo> {
    validate_placed_buffer_width(width)?;
    let reply = run_worker(worker, ["--placement-info", &width.to_string()], &[])?;
    parse_placement_info(&reply, width as u64)
}

fn validate_placed_buffer_width(width: usize) -> io::Result<()> {
    if !(1..=64 * 1024 * 1024).contains(&width) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid placed buffer width",
        ));
    }
    Ok(())
}

fn rgba8_placement_info(worker: &Path, [width, height]: [u32; 2]) -> io::Result<PlacementInfo> {
    if [width, height]
        .into_iter()
        .any(|size| !(1..=16384).contains(&size))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid placed texture dimensions",
        ));
    }
    let reply = run_worker(
        worker,
        [
            "--rgba8-placement-info",
            &width.to_string(),
            &height.to_string(),
        ],
        &[],
    )?;
    if reply == b"unsupported\n" {
        return Err(mixed_heap_unsupported());
    }
    parse_placement_info(&reply, u64::from(width) * u64::from(height) * 4)
}

fn mixed_heap_unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "mixed heaps require D3D12 Resource Heap Tier 2",
    )
}

struct PlacementInfo {
    bytes: u64,
    alignment: u64,
}

impl PlacementInfo {
    fn align_offset(&self, end: u64) -> io::Result<u64> {
        align_placement(end, self.alignment)
    }

    fn end_at(&self, offset: u64) -> io::Result<u64> {
        offset
            .checked_add(self.bytes)
            .filter(|_| offset.is_multiple_of(self.alignment))
            .ok_or_else(invalid_placement_offset)
    }
}

fn align_placement(end: u64, alignment: u64) -> io::Result<u64> {
    let padding = (alignment - end % alignment) % alignment;
    end.checked_add(padding)
        .ok_or_else(invalid_placement_offset)
}

fn invalid_placement_offset() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "invalid placed resource offset",
    )
}

fn parse_placement_info(reply: &[u8], minimum: u64) -> io::Result<PlacementInfo> {
    let text = std::str::from_utf8(reply).map_err(|_| invalid_reply())?;
    let (bytes, alignment) = text
        .strip_suffix('\n')
        .and_then(|line| line.split_once(' '))
        .ok_or_else(invalid_reply)?;
    let bytes = bytes.parse::<u64>().map_err(|_| invalid_reply())?;
    let alignment = alignment.parse::<u64>().map_err(|_| invalid_reply())?;
    if !alignment.is_power_of_two() || bytes < minimum || !bytes.is_multiple_of(alignment) {
        return Err(invalid_reply());
    }
    Ok(PlacementInfo { bytes, alignment })
}

fn probe_shared_allocation(worker: &Path, size: usize, access: MigrationAccess) -> io::Result<u64> {
    if !(PAYLOAD_BYTES..=1024 * 1024).contains(&size) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected 4 KiB to 1 MiB",
        ));
    }
    let command = if matches!(access, MigrationAccess::ShaderWrite) {
        "--allocation-size-uav"
    } else {
        "--allocation-size"
    };
    let reply = run_worker(worker, [command, &size.to_string()], &[])?;
    let bytes = std::str::from_utf8(&reply)
        .map_err(|_| invalid_reply())?
        .strip_suffix('\n')
        .ok_or_else(invalid_reply)?
        .parse::<u64>()
        .map_err(|_| invalid_reply())?;
    if bytes < size as u64 || bytes == u64::MAX {
        return Err(invalid_reply());
    }
    Ok(bytes)
}

struct AllocationOutcome<T> {
    callback: io::Result<T>,
    retirement: io::Result<()>,
}

impl<T> AllocationOutcome<T> {
    fn into_result(self) -> io::Result<T> {
        self.callback
            .and_then(|value| self.retirement.map(|()| value))
    }
}

#[derive(Default)]
struct AllocationOptions<'a> {
    consumer_fence: Option<&'a str>,
    unordered_access: bool,
}

fn allocate_shared<T: Send>(
    worker: &Path,
    resource: &str,
    fence: &str,
    options: AllocationOptions<'_>,
    local_cap: u64,
    initial: &[u8],
    use_buffer: impl FnOnce(&SharedAllocation) -> io::Result<T> + Send,
) -> io::Result<AllocationOutcome<T>> {
    let AllocationOptions {
        consumer_fence,
        unordered_access,
    } = options;
    if let Some(consumer_fence) = consumer_fence {
        validate_write_handoff(resource, fence, consumer_fence, 1)?;
    } else {
        validate_handoff(resource, fence, 1)?;
    }
    let cap = local_cap.to_string();
    if !(PAYLOAD_BYTES..=1024 * 1024).contains(&initial.len()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "allocation requires 4 KiB to 1 MiB",
        ));
    }
    let size = initial.len().to_string();
    let mut args = if unordered_access {
        vec!["--allocate-uav", resource, fence, &cap, &size]
    } else if initial.len() == PAYLOAD_BYTES {
        vec!["--allocate", resource, fence, &cap]
    } else {
        vec!["--allocate-sized", resource, fence, &cap, &size]
    };
    args.extend(consumer_fence);
    run_worker_conversation(worker, args, |mut input, output| {
        input.write_all(initial)?;
        input.flush()?;
        let mut output = BufReader::new(output);
        if shared_line(&mut output)? != b"VUMA-SHARED-ALLOCATE/1\n" {
            return Err(invalid_reply());
        }
        let line = shared_line(&mut output)?;
        let allocation = parse_allocation(&line[..line.len() - 1], local_cap)?;
        if allocation.allocation_bytes < initial.len() as u64 {
            return Err(invalid_reply());
        }
        let result = use_buffer(&allocation);
        drop(input);
        let retirement = if consumer_fence.is_some() {
            shared_line(&mut output).and_then(|line| verify_retirement(&line))
        } else {
            Ok(())
        };
        if !output.fill_buf()?.is_empty() {
            return Err(invalid_reply());
        }
        Ok(AllocationOutcome {
            callback: result,
            retirement,
        })
    })
}

fn verify_retirement(line: &[u8]) -> io::Result<()> {
    match line {
        b"retired 1\n" => Ok(()),
        b"consumer-incomplete\n" => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "consumer fence did not confirm retirement",
        )),
        _ => Err(invalid_reply()),
    }
}

fn parse_allocation(line: &[u8], cap: u64) -> io::Result<SharedAllocation> {
    if line == b"denied" {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "shared allocation denied by local budget or caller cap",
        ));
    }
    let text = std::str::from_utf8(line).map_err(|_| invalid_reply())?;
    let fields = text.split_ascii_whitespace().collect::<Vec<_>>();
    let ["local", bytes, budget, usage, debug, "1"] = fields.as_slice() else {
        return Err(invalid_reply());
    };
    let number = |value: &str| value.parse::<u64>().map_err(|_| invalid_reply());
    let allocation_bytes = number(bytes)?;
    let local_budget = number(budget)?;
    let local_usage = number(usage)?;
    if allocation_bytes < PAYLOAD_BYTES as u64
        || allocation_bytes > cap
        || allocation_bytes > local_budget.saturating_sub(local_usage)
    {
        return Err(invalid_reply());
    }
    Ok(SharedAllocation {
        allocation_bytes,
        local_budget,
        local_usage,
        debug_layer: debug_value(debug)?,
        ready: 1,
    })
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.encode_utf16().count() <= 240 && !name.contains('\0')
}

fn validate_handoff(resource: &str, fence: &str, ready: u64) -> io::Result<()> {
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
    Ok(())
}

pub struct SharedWrite {
    pub debug_layer: bool,
    pub return_fence: u64,
    pub bytes_verified: usize,
}

/// Replace a caller-owned buffer only when it matches the expected old bytes.
/// The buffer remains in COMMON state when the separate return fence advances.
/// The caller keeps all handles alive and grants exclusive access as for
/// [verify_shared_buffer]. Only the reader/writer may signal the return fence.
/// An unconfirmed write must not be retried without inspecting the return fence.
pub fn replace_shared_buffer(
    worker: &Path,
    resource: &str,
    owner_fence: &str,
    return_fence: &str,
    ready: u64,
    expected: &[u8; PAYLOAD_BYTES],
    replacement: &[u8; PAYLOAD_BYTES],
) -> io::Result<SharedWrite> {
    validate_write_handoff(resource, owner_fence, return_fence, ready)?;
    let payload = [expected.as_slice(), replacement.as_slice()].concat();
    let ready_arg = ready.to_string();
    let reply = run_worker(
        worker,
        [resource, owner_fence, &ready_arg, return_fence],
        &payload,
    )?;
    verify_write_reply(&reply, ready, replacement)
}

pub(crate) fn validate_write_handoff(
    resource: &str,
    owner_fence: &str,
    return_fence: &str,
    ready: u64,
) -> io::Result<()> {
    validate_handoff(resource, owner_fence, ready)?;
    if !valid_name(return_fence) || return_fence == resource || return_fence == owner_fence {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid shared return fence name",
        ));
    }
    Ok(())
}

pub struct SharedHandoff<'a> {
    pub resource: &'a str,
    pub owner_fence: &'a str,
    pub return_fence: &'a str,
    pub ready: u64,
}

pub struct SharedPatch {
    pub completion: SharedWrite,
    pub copied_bytes: usize,
    pub runs: usize,
}

/// Update only the given ordered byte ranges of the shared buffer. The same
/// ownership and fencing requirements as [replace_shared_buffer] apply.
/// The ranges must cover every difference between the two supplied payloads.
pub fn patch_shared_buffer(
    worker: &Path,
    handoff: SharedHandoff<'_>,
    expected: &[u8; PAYLOAD_BYTES],
    replacement: &[u8; PAYLOAD_BYTES],
    ranges: &[Range<usize>],
) -> io::Result<SharedPatch> {
    patch_window(worker, handoff, None, expected, replacement, ranges)
}

/// Patch a 4 KiB window at a byte offset inside a larger shared buffer.
/// Range offsets are relative to the window. Ownership rules match `patch_shared_buffer`.
pub fn patch_shared_window(
    worker: &Path,
    handoff: SharedHandoff<'_>,
    offset: u64,
    expected: &[u8; PAYLOAD_BYTES],
    replacement: &[u8; PAYLOAD_BYTES],
    ranges: &[Range<usize>],
) -> io::Result<SharedPatch> {
    if offset.checked_add(PAYLOAD_BYTES as u64).is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "shared window offset overflows",
        ));
    }
    patch_window(worker, handoff, Some(offset), expected, replacement, ranges)
}

fn patch_window(
    worker: &Path,
    handoff: SharedHandoff<'_>,
    offset: Option<u64>,
    expected: &[u8; PAYLOAD_BYTES],
    replacement: &[u8; PAYLOAD_BYTES],
    ranges: &[Range<usize>],
) -> io::Result<SharedPatch> {
    let SharedHandoff {
        resource,
        owner_fence,
        return_fence,
        ready,
    } = handoff;
    validate_write_handoff(resource, owner_fence, return_fence, ready)?;
    let (encoded, patch) = encode_shared_patch(expected, replacement, ranges)?;
    let ready_arg = ready.to_string();
    let offset_arg = offset.map(|value| value.to_string());
    let mut args = Vec::new();
    if let Some(offset) = offset_arg.as_deref() {
        args.extend(["--window", offset]);
    }
    args.extend([resource, owner_fence, &ready_arg, return_fence]);
    args.extend(encoded.iter().map(String::as_str));
    let payload = [expected.as_slice(), patch.as_slice()].concat();
    let reply = run_worker(worker, args, &payload)?;
    verify_patch_reply(&reply, ready, replacement, patch.len(), ranges.len(), 2)
}

fn verify_patch_reply(
    reply: &[u8],
    ready: u64,
    replacement: &[u8; PAYLOAD_BYTES],
    copied_bytes: usize,
    runs: usize,
    transfer_fence: usize,
) -> io::Result<SharedPatch> {
    let (header, bytes) = shared_reply(reply, b"VUMA-SHARED-PATCH/1")?;
    let suffix = format!(" {copied_bytes} {runs}");
    let header = if header == "mismatch" {
        header
    } else {
        header.strip_suffix(&suffix).ok_or_else(invalid_reply)?
    };
    let completion = check_write_receipt(header, bytes, ready, replacement, transfer_fence)?;
    Ok(SharedPatch {
        completion,
        copied_bytes,
        runs,
    })
}

pub const MAX_SHARED_PATCHES: usize = 32;

/// A single worker for up to 32 ordered handoffs on one shared buffer.
pub struct SharedPatchSession<'a> {
    input: &'a mut dyn Write,
    output: &'a mut dyn BufRead,
    completed: usize,
    last_ready: u64,
    cumulative_fences: bool,
    windows: bool,
    failed: bool,
}

/// Reuse the D3D12 device across bounded patches. The owner must keep all
/// named objects alive until the session closes, and give exclusive access
/// to the buffer for each handoff, just as in [patch_shared_buffer].
pub fn run_shared_patch_session<T: Send>(
    worker: &Path,
    resource: &str,
    owner_fence: &str,
    return_fence: &str,
    operation: impl FnOnce(&mut SharedPatchSession<'_>) -> io::Result<T> + Send,
) -> io::Result<T> {
    validate_write_handoff(resource, owner_fence, return_fence, 1)?;
    run_worker_conversation(
        worker,
        ["--patch-session", resource, owner_fence, return_fence],
        |input, output| exchange_shared_session(input, BufReader::new(output), operation),
    )
}

/// Keep a worker open while patching different 4 KiB windows of one shared resource.
pub fn run_shared_window_session<T: Send>(
    worker: &Path,
    resource: &str,
    owner_fence: &str,
    return_fence: &str,
    operation: impl FnOnce(&mut SharedPatchSession<'_>) -> io::Result<T> + Send,
) -> io::Result<T> {
    validate_write_handoff(resource, owner_fence, return_fence, 1)?;
    run_worker_conversation(
        worker,
        ["--window-session", resource, owner_fence, return_fence],
        |input, output| exchange_shared_session(input, BufReader::new(output), operation),
    )
}

fn exchange_shared_session<T>(
    mut input: impl Write,
    mut output: impl BufRead,
    operation: impl FnOnce(&mut SharedPatchSession<'_>) -> io::Result<T>,
) -> io::Result<T> {
    let (cumulative_fences, windows) = match shared_line(&mut output)?.as_slice() {
        b"VUMA-SHARED-SESSION/3\n" => (true, true),
        b"VUMA-SHARED-SESSION/2\n" => (true, false),
        b"VUMA-SHARED-SESSION/1\n" => (false, false),
        _ => return Err(invalid_reply()),
    };
    let mut session = SharedPatchSession {
        input: &mut input,
        output: &mut output,
        completed: 0,
        last_ready: 0,
        cumulative_fences,
        windows,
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
}

impl SharedPatchSession<'_> {
    pub fn patch(
        &mut self,
        ready: u64,
        expected: &[u8; PAYLOAD_BYTES],
        replacement: &[u8; PAYLOAD_BYTES],
        ranges: &[Range<usize>],
    ) -> io::Result<SharedPatch> {
        self.patch_at(ready, None, expected, replacement, ranges)
    }

    /// Submit ranges relative to the selected window, under a fresh owner fence.
    pub fn patch_window(
        &mut self,
        ready: u64,
        offset: u64,
        expected: &[u8; PAYLOAD_BYTES],
        replacement: &[u8; PAYLOAD_BYTES],
        ranges: &[Range<usize>],
    ) -> io::Result<SharedPatch> {
        if !self.windows || offset.checked_add(PAYLOAD_BYTES as u64).is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid window or session does not support windows",
            ));
        }
        self.patch_at(ready, Some(offset), expected, replacement, ranges)
    }

    fn patch_at(
        &mut self,
        ready: u64,
        offset: Option<u64>,
        expected: &[u8; PAYLOAD_BYTES],
        replacement: &[u8; PAYLOAD_BYTES],
        ranges: &[Range<usize>],
    ) -> io::Result<SharedPatch> {
        if self.failed {
            return Err(invalid_reply());
        }
        if self.completed == MAX_SHARED_PATCHES || ready <= self.last_ready || ready == u64::MAX {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid shared session handoff or limit exceeded",
            ));
        }
        let (encoded, patch) = encode_shared_patch(expected, replacement, ranges)?;
        self.failed = true;
        let window = offset.map_or_else(String::new, |offset| format!(" @{offset}"));
        writeln!(self.input, "{ready}{window} {}", encoded.join(" "))?;
        self.input.write_all(expected)?;
        self.input.write_all(&patch)?;
        self.input.flush()?;
        let mut reply = shared_line(&mut self.output)?;
        if reply != b"VUMA-SHARED-PATCH/1\n" {
            return Err(invalid_reply());
        }
        let receipt = shared_line(&mut self.output)?;
        reply.extend_from_slice(&receipt);
        if receipt != b"not-ready\n" && receipt != b"mismatch\n" {
            let mut returned = [0; PAYLOAD_BYTES];
            self.output.read_exact(&mut returned)?;
            reply.extend_from_slice(&returned);
        }
        let transfer_fence = if self.cumulative_fences {
            2 * (self.completed + 1)
        } else {
            2
        };
        let verified = verify_patch_reply(
            &reply,
            ready,
            replacement,
            patch.len(),
            ranges.len(),
            transfer_fence,
        )?;
        self.completed += 1;
        self.last_ready = ready;
        self.failed = false;
        Ok(verified)
    }
}

pub(crate) fn shared_line(reader: &mut impl BufRead) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    reader.take(128).read_until(b'\n', &mut line)?;
    if line.last() != Some(&b'\n') {
        return Err(invalid_reply());
    }
    Ok(line)
}

fn encode_shared_patch(
    expected: &[u8; PAYLOAD_BYTES],
    replacement: &[u8; PAYLOAD_BYTES],
    ranges: &[Range<usize>],
) -> io::Result<(Vec<String>, Vec<u8>)> {
    let encoded = crate::patch::encode(replacement, ranges)?;
    let mut reconstructed = *expected;
    for range in ranges {
        reconstructed[range.clone()].copy_from_slice(&replacement[range.clone()]);
    }
    if reconstructed != *replacement {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "shared patch omits changed bytes",
        ));
    }
    Ok(encoded)
}

fn verify_write_reply(
    reply: &[u8],
    ready: u64,
    replacement: &[u8; PAYLOAD_BYTES],
) -> io::Result<SharedWrite> {
    let (header, bytes) = shared_reply(reply, b"VUMA-SHARED-WRITE/1")?;
    check_write_receipt(header, bytes, ready, replacement, 2)
}

fn check_write_receipt(
    header: &str,
    bytes: &[u8],
    ready: u64,
    replacement: &[u8; PAYLOAD_BYTES],
    transfer_fence: usize,
) -> io::Result<SharedWrite> {
    if header == "mismatch" && bytes.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "shared buffer does not match expected old data",
        ));
    }
    let fields: Vec<_> = header.split_ascii_whitespace().collect();
    let [debug, owner, transfer, returned] = fields.as_slice() else {
        return Err(invalid_reply());
    };
    let debug_layer = debug_value(debug)?;
    if transfer.parse::<usize>().ok() != Some(transfer_fence)
        || owner.parse::<u64>().ok() != Some(ready)
        || returned.parse::<u64>().ok() != Some(ready)
        || bytes != replacement
    {
        return Err(invalid_reply());
    }
    Ok(SharedWrite {
        debug_layer,
        return_fence: ready,
        bytes_verified: bytes.len(),
    })
}

fn shared_reply<'a>(reply: &'a [u8], protocol: &[u8]) -> io::Result<(&'a str, &'a [u8])> {
    let mut fields = reply.splitn(3, |&byte| byte == b'\n');
    if fields.next() != Some(protocol) {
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
    Ok((
        std::str::from_utf8(header).map_err(|_| invalid_reply())?,
        bytes,
    ))
}

fn debug_value(value: &str) -> io::Result<bool> {
    match value {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err(invalid_reply()),
    }
}

fn verify_reply(reply: &[u8], ready: u64, expected: &[u8]) -> io::Result<SharedRead> {
    let (debug_layer, owner_fence, bytes) = parse_shared_read(reply, ready)?;
    if bytes != expected {
        return Err(invalid_reply());
    }
    Ok(SharedRead {
        debug_layer,
        owner_fence,
        read_fence: 1,
        bytes_verified: bytes.len(),
    })
}

fn parse_shared_read(reply: &[u8], ready: u64) -> io::Result<(bool, u64, &[u8])> {
    let (header, bytes) = shared_reply(reply, b"VUMA-SHARED-READ/1")?;
    let fields: Vec<_> = header.split_ascii_whitespace().collect();
    let [debug, owner, "1"] = fields.as_slice() else {
        return Err(invalid_reply());
    };
    let debug_layer = debug_value(debug)?;
    let owner_fence = owner.parse::<u64>().map_err(|_| invalid_reply())?;
    if owner_fence < ready || owner_fence == u64::MAX {
        return Err(invalid_reply());
    }
    Ok((debug_layer, owner_fence, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collection_only_returns_queued_ranges_with_completed_signals() {
        let mut ranges: BTreeMap<_, _> = [1, 2, 3]
            .into_iter()
            .map(|value| {
                (
                    (value - 1) * 64,
                    ArenaRange {
                        bytes: 64,
                        id: value,
                        fence_at_placement: 0,
                        retirement_fence: Some(value),
                        queued_for_release: value != 2,
                    },
                )
            })
            .collect();
        assert_eq!(collect_arena_ranges(&mut ranges, 2), (1, 64));
        assert!(ranges.contains_key(&64));
        assert!(ranges.contains_key(&128));
        assert_eq!(collect_arena_ranges(&mut ranges, 3), (1, 64));
        assert_eq!(collect_arena_ranges(&mut ranges, 3), (0, 0));
    }

    #[test]
    fn reusable_arena_skips_live_ranges_and_fills_an_aligned_gap() {
        let tile = 64 * 1024;
        let mut ranges = BTreeMap::new();
        for index in 0..3 {
            ranges.insert(
                index * tile,
                ArenaRange {
                    bytes: tile,
                    id: index + 1,
                    fence_at_placement: 0,
                    retirement_fence: None,
                    queued_for_release: false,
                },
            );
        }
        let info = PlacementInfo {
            bytes: tile,
            alignment: tile,
        };
        assert_eq!(available_arena_offset(&ranges, &info).unwrap(), 3 * tile);
        ranges.remove(&tile);
        assert_eq!(available_arena_offset(&ranges, &info).unwrap(), tile);
        let larger = PlacementInfo {
            bytes: 2 * tile,
            alignment: tile,
        };
        assert_eq!(available_arena_offset(&ranges, &larger).unwrap(), 3 * tile);
    }

    #[test]
    fn packed_heap_denies_insufficient_logical_capacity_before_starting_a_worker() {
        let error =
            plan_packed_mixed_heap(Path::new("unused-worker.exe"), &[1024], &[[16, 16]], 2047)
                .err()
                .expect("logical allocation exceeds available bytes");
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    }

    #[test]
    fn reducing_pool_cap_preserves_charges_and_blocks_admission() {
        let pool = SharedAllocationPool::new(64);
        pool.reserve(48).unwrap();
        pool.set_cap(32);
        assert_eq!(pool.used_bytes(), 48);
        assert_eq!(
            pool.budget_snapshot(),
            SharedPoolBudget {
                cap: 32,
                used: 48,
                available: 0
            }
        );
        assert_eq!(
            pool.reserve(1).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        pool.release(24);
        pool.reserve(8).unwrap();
        assert_eq!(pool.used_bytes(), 32);
        pool.set_cap(64);
        assert_eq!(pool.budget_snapshot().available, 32);
        pool.reserve(32).unwrap();
        assert_eq!(pool.used_bytes(), 64);
    }

    #[test]
    fn rejects_invalid_shared_descriptors_before_the_first_request() {
        let payload = vec![0; PAYLOAD_BYTES];
        let good = SharedBufferRequest {
            names: ["buffer-0", "ready-0", "done-0"],
            initial: &payload,
        };
        let oversized_name = "x".repeat(241);
        let invalid = [
            SharedBufferRequest {
                names: ["buffer-1", "ready-1", "buffer-0"],
                initial: &payload,
            },
            SharedBufferRequest {
                names: ["buffer-1", "ready-1", "ready-1"],
                initial: &payload,
            },
            SharedBufferRequest {
                names: ["buffer-1", &oversized_name, "done-1"],
                initial: &payload,
            },
            SharedBufferRequest {
                names: ["buffer-1", "ready-1", "done-1"],
                initial: &payload[..PAYLOAD_BYTES - 1],
            },
        ];
        for bad in invalid {
            let source_called = std::cell::Cell::new(false);
            let result = run_live_shader_residency(
                Path::new("unused-worker"),
                65_536,
                &[SharedBufferRequest { ..good }, bad],
                || {
                    source_called.set(true);
                    Ok(None)
                },
                |_, _| unreachable!("no handoff is possible"),
                |_| unreachable!("no eviction is possible"),
            );
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
            assert!(!source_called.get());
        }
    }

    #[test]
    fn distinct_shared_descriptors_allow_a_clean_empty_session() {
        let payload = vec![0; PAYLOAD_BYTES];
        let buffers = [
            SharedBufferRequest {
                names: ["buffer", "ready", "done"],
                initial: &payload,
            },
            SharedBufferRequest {
                names: ["Buffer", "Ready", "Done"],
                initial: &payload,
            },
        ];
        let mut source_calls = 0;
        run_live_shader_residency(
            Path::new("unused-worker"),
            65_536,
            &buffers,
            || {
                source_calls += 1;
                Ok(None)
            },
            |_, _| unreachable!("no handoff was requested"),
            |_| unreachable!("nothing is resident"),
        )
        .unwrap();
        assert_eq!(source_calls, 1);
    }

    #[test]
    #[ignore = "requires two native processes and a D3D12 hardware adapter"]
    fn verifies_buffer_from_independent_d3d12_owner() {
        use crate::run_worker_conversation;
        use std::io::{BufRead, BufReader, Write};

        let owner = std::env::var_os("VUMA_SHARED_OWNER").expect("shared owner path");
        let worker = std::env::var_os("VUMA_SHARED_WORKER").expect("shared worker path");
        let require_debug = std::env::var_os("VUMA_REQUIRE_DEBUG_LAYER").is_some();
        let (resource, owner_fence) = run_worker_conversation(
            Path::new(&owner),
            std::iter::empty::<&str>(),
            |mut commands, output| {
                let mut reader = BufReader::new(output);
                let mut line = String::new();
                let mut names = None;
                for (index, seed) in [13, 7, 7].into_iter().enumerate() {
                    line.clear();
                    reader.read_line(&mut line)?;
                    let fields: Vec<_> = line.split_ascii_whitespace().collect();
                    let [resource, fence, returned, ready] = fields.as_slice() else {
                        return Err(invalid_reply());
                    };
                    let ready = ready.parse::<u64>().map_err(|_| invalid_reply())?;
                    assert_eq!(ready, index as u64 + 1);
                    names = Some((resource.to_string(), fence.to_string()));
                    let bytes = std::array::from_fn(|i| ((i * seed + 19) % 251) as u8);
                    if index == 0 {
                        let blocked = verify_shared_buffer(
                            Path::new(&worker),
                            resource,
                            fence,
                            ready + 1,
                            &bytes,
                        );
                        assert!(matches!(blocked, Err(e) if e.kind() == io::ErrorKind::TimedOut));
                    }
                    let report =
                        verify_shared_buffer(Path::new(&worker), resource, fence, ready, &bytes)?;
                    assert_eq!(
                        (report.owner_fence, report.read_fence, report.bytes_verified),
                        (ready, 1, PAYLOAD_BYTES)
                    );
                    assert!(!require_debug || report.debug_layer);
                    let acknowledgement = if index == 0 {
                        b"V"
                    } else if index == 1 {
                        let replacement = std::array::from_fn(|i| ((i * 29 + 19) % 251) as u8);
                        let wrong = [0; PAYLOAD_BYTES];
                        let refused = replace_shared_buffer(
                            Path::new(&worker),
                            resource,
                            fence,
                            returned,
                            ready,
                            &wrong,
                            &replacement,
                        );
                        assert!(
                            matches!(refused, Err(e) if e.kind() == io::ErrorKind::InvalidData)
                        );
                        let after_refusal = verify_shared_buffer(
                            Path::new(&worker),
                            resource,
                            fence,
                            ready,
                            &bytes,
                        )?;
                        assert_eq!(after_refusal.bytes_verified, PAYLOAD_BYTES);
                        let report = replace_shared_buffer(
                            Path::new(&worker),
                            resource,
                            fence,
                            returned,
                            ready,
                            &bytes,
                            &replacement,
                        )?;
                        assert_eq!(
                            (report.return_fence, report.bytes_verified),
                            (ready, PAYLOAD_BYTES)
                        );
                        assert!(!require_debug || report.debug_layer);
                        let repeated = replace_shared_buffer(
                            Path::new(&worker),
                            resource,
                            fence,
                            returned,
                            ready,
                            &replacement,
                            &wrong,
                        );
                        assert!(repeated.is_err());
                        b"W"
                    } else {
                        let mut replacement = bytes;
                        replacement[16..48].fill(0x7f);
                        replacement[2048..2064].fill(0xb5);
                        let report = patch_shared_buffer(
                            Path::new(&worker),
                            SharedHandoff {
                                resource,
                                owner_fence: fence,
                                return_fence: returned,
                                ready,
                            },
                            &bytes,
                            &replacement,
                            &[16..48, 2048..2064],
                        )?;
                        assert!(!require_debug || report.completion.debug_layer);
                        assert_eq!(
                            (
                                report.completion.return_fence,
                                report.completion.bytes_verified
                            ),
                            (ready, PAYLOAD_BYTES)
                        );
                        assert_eq!((report.copied_bytes, report.runs), (48, 2));
                        b"P"
                    };
                    commands.write_all(acknowledgement)?;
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
                names.ok_or_else(invalid_reply)
            },
        )
        .unwrap();
        let closed = verify_shared_buffer(
            Path::new(&worker),
            &resource,
            &owner_fence,
            3,
            &[0; PAYLOAD_BYTES],
        );
        let error = closed
            .err()
            .expect("owner handles must close on process exit");
        assert!(error.to_string().contains("Open named D3D12 handle"));
        println!("shared D3D12 | owner_rounds=3 | bytes_verified=12288 | owner_timeout=verified | owner_reuse=verified | shared_write=4096 | stale_input=preserved | replay=rejected | owner_exit=closed | patch_bytes=48 | patch_runs=2");
    }

    fn median_ns(mut samples: Vec<u128>) -> u128 {
        samples.sort_unstable();
        let mid = samples.len() / 2;
        if samples.len().is_multiple_of(2) {
            samples[mid - 1].midpoint(samples[mid])
        } else {
            samples[mid]
        }
    }

    #[test]
    #[ignore = "requires two native processes and a D3D12 hardware adapter"]
    fn measures_shared_full_and_partial_write_wall_time() {
        use crate::run_worker_conversation;
        use std::{
            io::{BufRead, BufReader, Write},
            time::Instant,
        };

        let owner = std::env::var_os("VUMA_SHARED_OWNER").expect("shared owner path");
        let worker = std::env::var_os("VUMA_SHARED_WORKER").expect("shared worker path");
        let report = std::env::var_os("VUMA_SHARED_BENCH_CSV").expect("CSV output path");
        let require_debug = std::env::var_os("VUMA_REQUIRE_DEBUG_LAYER").is_some();
        let (csv, full, partial) = run_worker_conversation(
            Path::new(&owner),
            ["--benchmark"],
            |mut commands, output| {
                let mut reader = BufReader::new(output);
                let mut csv =
                    String::from("sample,mode,write_bytes,readback_bytes,wall_ns,debug_layer\n");
                let mut samples = [Vec::new(), Vec::new()];
                let mut line = String::new();
                for index in 0..40 {
                    line.clear();
                    reader.read_line(&mut line)?;
                    let fields: Vec<_> = line.split_ascii_whitespace().collect();
                    let [resource, owner_fence, return_fence, ready] = fields.as_slice() else {
                        return Err(invalid_reply());
                    };
                    let ready = ready.parse::<u64>().map_err(|_| invalid_reply())?;
                    assert_eq!(ready, index as u64 + 1);
                    let seed = if index == 0 { 13 } else { 7 };
                    let expected = std::array::from_fn(|i| ((i * seed + 19) % 251) as u8);
                    let mut replacement = expected;
                    replacement[16..48].fill(0x7f);
                    replacement[2048..2064].fill(0xb5);
                    let use_partial = matches!(index % 4, 1 | 2);
                    let start = Instant::now();
                    let (result, write_bytes, mode) = if use_partial {
                        let result = patch_shared_buffer(
                            Path::new(&worker),
                            SharedHandoff {
                                resource,
                                owner_fence,
                                return_fence,
                                ready,
                            },
                            &expected,
                            &replacement,
                            &[16..48, 2048..2064],
                        )?;
                        assert_eq!(result.runs, 2);
                        (result.completion, result.copied_bytes, "partial")
                    } else {
                        let result = replace_shared_buffer(
                            Path::new(&worker),
                            resource,
                            owner_fence,
                            return_fence,
                            ready,
                            &expected,
                            &replacement,
                        )?;
                        (result, PAYLOAD_BYTES, "full")
                    };
                    let elapsed = start.elapsed().as_nanos();
                    assert_eq!(
                        (result.return_fence, result.bytes_verified),
                        (ready, PAYLOAD_BYTES)
                    );
                    assert_eq!(write_bytes, if use_partial { 48 } else { PAYLOAD_BYTES });
                    assert!(!require_debug || result.debug_layer);
                    samples[usize::from(use_partial)].push(elapsed);
                    use std::fmt::Write as _;
                    writeln!(
                        &mut csv,
                        "{ready},{mode},{write_bytes},{},{elapsed},{}",
                        2 * PAYLOAD_BYTES,
                        result.debug_layer
                    )
                    .unwrap();
                    commands.write_all(b"P")?;
                    commands.flush()?;
                }
                line.clear();
                reader.read_line(&mut line)?;
                assert!(
                    line.trim_end() == "owner-verified 1"
                        || (!require_debug && line.trim_end() == "owner-verified 0")
                );
                assert!(reader.fill_buf()?.is_empty());
                let [full, partial] = samples;
                Ok((csv, full, partial))
            },
        )
        .unwrap();
        assert_eq!((full.len(), partial.len()), (20, 20));
        println!(
            "shared write baseline | samples=20+20 | full_median_ns={} | partial_median_ns={}",
            median_ns(full),
            median_ns(partial)
        );
        std::fs::write(report, csv).unwrap();
    }

    #[test]
    #[ignore = "requires two native processes and a D3D12 hardware adapter"]
    fn measures_shared_patch_worker_reuse() {
        use std::{
            io::{BufRead, BufReader, Write},
            time::Instant,
        };

        let owner = std::env::var_os("VUMA_SHARED_OWNER").expect("shared owner path");
        let worker = std::env::var_os("VUMA_SHARED_WORKER").expect("shared worker path");
        let report = std::env::var_os("VUMA_SHARED_BENCH_CSV").expect("CSV output path");
        let require_debug = std::env::var_os("VUMA_REQUIRE_DEBUG_LAYER").is_some();
        let (csv, fresh, reused, session_start_ns) = run_worker_conversation(
            Path::new(&owner),
            ["--benchmark"],
            |mut commands, output| {
                let mut reader = BufReader::new(output);
                let mut line = String::new();
                reader.read_line(&mut line)?;
                let fields: Vec<_> = line.split_ascii_whitespace().map(str::to_owned).collect();
                let [resource, owner_fence, return_fence, _] = fields.as_slice() else {
                    return Err(invalid_reply());
                };
                let starting = Instant::now();
                let measured = run_shared_patch_session(
                    Path::new(&worker),
                    resource,
                    owner_fence,
                    return_fence,
                    |session| {
                        let session_start = starting.elapsed().as_nanos();
                        let mut csv = String::from(
                            "sample,mode,write_bytes,readback_bytes,wall_ns,debug_layer\n",
                        );
                        let mut samples = [Vec::new(), Vec::new()];
                        for index in 0..40 {
                            if index != 0 {
                                line.clear();
                                reader.read_line(&mut line)?;
                            }
                            let ready = index as u64 + 1;
                            let expected_line =
                                format!("{resource} {owner_fence} {return_fence} {ready}");
                            assert_eq!(line.trim_end(), expected_line);
                            let seed = if index == 0 { 13 } else { 7 };
                            let expected = std::array::from_fn(|i| ((i * seed + 19) % 251) as u8);
                            let mut replacement = expected;
                            replacement[16..48].fill(0x7f);
                            replacement[2048..2064].fill(0xb5);
                            let ranges = [16..48, 2048..2064];
                            let reuse = matches!(index % 4, 1 | 2);
                            let start = Instant::now();
                            let result = if reuse {
                                session.patch(ready, &expected, &replacement, &ranges)?
                            } else {
                                patch_shared_buffer(
                                    Path::new(&worker),
                                    SharedHandoff {
                                        resource,
                                        owner_fence,
                                        return_fence,
                                        ready,
                                    },
                                    &expected,
                                    &replacement,
                                    &ranges,
                                )?
                            };
                            let elapsed = start.elapsed().as_nanos();
                            assert_eq!(
                                (
                                    result.completion.return_fence,
                                    result.completion.bytes_verified
                                ),
                                (ready, PAYLOAD_BYTES)
                            );
                            assert_eq!((result.copied_bytes, result.runs), (48, 2));
                            assert!(!require_debug || result.completion.debug_layer);
                            samples[usize::from(reuse)].push(elapsed);
                            let mode = if reuse { "reused" } else { "fresh" };
                            use std::fmt::Write as _;
                            writeln!(
                                &mut csv,
                                "{ready},{mode},48,{},{elapsed},{}",
                                2 * PAYLOAD_BYTES,
                                result.completion.debug_layer
                            )
                            .unwrap();
                            commands.write_all(b"P")?;
                            commands.flush()?;
                        }
                        let [fresh, reused] = samples;
                        Ok((csv, fresh, reused, session_start))
                    },
                )?;
                line.clear();
                reader.read_line(&mut line)?;
                assert!(
                    line.trim_end() == "owner-verified 1"
                        || (!require_debug && line.trim_end() == "owner-verified 0")
                );
                assert!(reader.fill_buf()?.is_empty());
                Ok(measured)
            },
        )
        .unwrap();
        assert_eq!((fresh.len(), reused.len()), (20, 20));
        println!("shared worker reuse | samples=20+20 | fresh_median_ns={} | reused_median_ns={} | session_start_ns={session_start_ns}",
            median_ns(fresh), median_ns(reused));
        std::fs::write(report, csv).unwrap();
    }

    #[test]
    fn reused_queue_rejects_repeated_completion() {
        let bytes = [17; PAYLOAD_BYTES];
        let mut reply = b"VUMA-SHARED-SESSION/2\nVUMA-SHARED-PATCH/1\n1 2 2 2 4 1\n".to_vec();
        reply.extend_from_slice(&bytes);
        reply.extend_from_slice(b"VUMA-SHARED-PATCH/1\n1 3 2 3 4 1\n");
        reply.extend_from_slice(&bytes);
        let mut first_verified = false;
        let result = exchange_shared_session(io::sink(), reply.as_slice(), |session| {
            let ranges = std::slice::from_ref(&(16..20));
            session.patch(2, &bytes, &bytes, ranges)?;
            first_verified = true;
            assert!(session.patch(3, &bytes, &bytes, ranges).is_err());
            Ok(())
        });
        assert!(first_verified);
        assert!(result.is_err());
    }

    #[test]
    fn shared_session_stops_after_invalid_reply() {
        let mut input = Vec::new();
        let reply = b"VUMA-SHARED-SESSION/1\nVUMA-SHARED-PATCH/1\n1 2 2 1 4 1\n".to_vec();
        let expected = [17; PAYLOAD_BYTES];
        let mut replacement = expected;
        replacement[16..20].fill(42);
        let result = exchange_shared_session(&mut input, reply.as_slice(), |session| {
            let ranges = std::slice::from_ref(&(16..20));
            assert!(session.patch(2, &expected, &replacement, ranges).is_err());
            assert!(session.patch(3, &expected, &replacement, ranges).is_err());
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(input.len(), b"2 16:4\n".len() + PAYLOAD_BYTES + 4);
    }

    #[test]
    fn benchmark_median_handles_even_and_odd_sizes() {
        assert_eq!(median_ns(vec![99, 10, 12, 14]), 13);
        assert_eq!(median_ns(vec![15, 2, 8]), 8);
    }

    #[test]
    #[ignore = "requires two native processes and a D3D12 hardware adapter"]
    fn patches_middle_of_shared_allocation_without_touching_neighbors() {
        let owner = std::env::var_os("VUMA_SHARED_OWNER").unwrap();
        let worker = std::env::var_os("VUMA_SHARED_WORKER").unwrap();
        run_worker_conversation(Path::new(&owner), ["--window"], |mut commands, output| {
            let mut reader = BufReader::new(output);
            let mut line = String::new();
            reader.read_line(&mut line)?;
            let fields: Vec<_> = line.split_ascii_whitespace().collect();
            let [resource, owner_fence, return_fence, "1"] = fields.as_slice() else { return Err(invalid_reply()); };
            let handoff = || SharedHandoff { resource, owner_fence, return_fence, ready: 1 };
            let bytes = std::array::from_fn(|i| ((i * 13 + 19) % 251) as u8);
            let mut replacement = bytes;
            replacement[16..48].fill(0x7f);
            replacement[2048..2064].fill(0xb5);
            let ranges = [16..48, 2048..2064];
            let failed = patch_shared_window(Path::new(&worker), handoff(), 2 * PAYLOAD_BYTES as u64 + 1, &bytes, &replacement, &ranges);
            assert!(failed.err().unwrap().to_string().contains("shape or window"));
            let report = patch_shared_window(Path::new(&worker), handoff(), PAYLOAD_BYTES as u64, &bytes, &replacement, &ranges)?;
            assert_eq!((report.copied_bytes, report.completion.return_fence), (48, 1));
            assert!(std::env::var_os("VUMA_REQUIRE_DEBUG_LAYER").is_none() || report.completion.debug_layer);
            commands.write_all(b"P")?;
            commands.flush()?;
            line.clear();
            reader.read_line(&mut line)?;
            assert!(line.starts_with("owner-verified "));
            println!("shared window | allocation=12288 | patch_bytes=48 | owner_verified=12288 | out_of_bounds=rejected");
            Ok(())
        }).unwrap();
    }

    #[test]
    #[ignore = "requires two native processes and a D3D12 hardware adapter"]
    fn patches_three_windows_in_one_hardware_session() {
        let owner = std::env::var_os("VUMA_SHARED_OWNER").unwrap();
        let worker = std::env::var_os("VUMA_SHARED_WORKER").unwrap();
        let require_debug = std::env::var_os("VUMA_REQUIRE_DEBUG_LAYER").is_some();
        run_worker_conversation(Path::new(&owner), ["--windows"], |mut commands, output| {
            let mut reader = BufReader::new(output);
            let mut line = String::new();
            reader.read_line(&mut line)?;
            let names: Vec<_> = line.split_ascii_whitespace().map(str::to_owned).collect();
            let [resource, owner_fence, return_fence, _] = names.as_slice() else { return Err(invalid_reply()); };
            run_shared_window_session(Path::new(&worker), resource, owner_fence, return_fence, |session| {
                for (index, offset) in [4096, 0, 8192].into_iter().enumerate() {
                    if index != 0 {
                        line.clear();
                        reader.read_line(&mut line)?;
                    }
                    let ready = index as u64 + 1;
                    assert_eq!(line.trim_end(), format!("{resource} {owner_fence} {return_fence} {ready}"));
                    let seed = if index == 0 { 13 } else { 7 };
                    let bytes = std::array::from_fn(|i| ((i * seed + 19) % 251) as u8);
                    let mut replacement = bytes;
                    replacement[16..48].fill(0x7f);
                    replacement[2048..2064].fill(0xb5);
                    let report = session.patch_window(ready, offset, &bytes, &replacement, &[16..48, 2048..2064])?;
                    assert_eq!((report.copied_bytes, report.completion.return_fence), (48, ready));
                    assert!(!require_debug || report.completion.debug_layer);
                    commands.write_all(b"P")?;
                    commands.flush()?;
                }
                Ok(())
            })?;
            line.clear();
            reader.read_line(&mut line)?;
            assert!(line.trim_end() == "owner-verified 1" || (!require_debug && line.trim_end() == "owner-verified 0"));
            println!("shared window session | handoffs=3 | bytes_written=144 | owner_bytes_verified=36864");
            Ok(())
        }).unwrap();
    }

    #[test]
    fn window_session_sends_each_offset_and_checks_completion() {
        let bytes = [17; PAYLOAD_BYTES];
        let mut reply = b"VUMA-SHARED-SESSION/3\nVUMA-SHARED-PATCH/1\n1 2 2 2 1 1\n".to_vec();
        reply.extend_from_slice(&bytes);
        reply.extend_from_slice(b"VUMA-SHARED-PATCH/1\n1 3 4 3 1 1\n");
        reply.extend_from_slice(&bytes);
        let mut requests = Vec::new();
        exchange_shared_session(&mut requests, reply.as_slice(), |session| {
            let ranges = std::slice::from_ref(&(0..1));
            session.patch_window(2, 4096, &bytes, &bytes, ranges)?;
            session.patch_window(3, 8192, &bytes, &bytes, ranges)?;
            Ok(())
        })
        .unwrap();
        let first = b"2 @4096 0:1\n";
        let second = first.len() + PAYLOAD_BYTES + 1;
        assert!(requests.starts_with(first));
        assert!(requests[second..].starts_with(b"3 @8192 0:1\n"));
    }

    #[test]
    fn rejects_overflowing_shared_window_before_spawning() {
        let bytes = [0; PAYLOAD_BYTES];
        let result = patch_shared_window(
            Path::new("missing-worker"),
            SharedHandoff {
                resource: "buffer",
                owner_fence: "owner",
                return_fence: "return",
                ready: 1,
            },
            u64::MAX,
            &bytes,
            &bytes,
            std::slice::from_ref(&(0..1)),
        );
        assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::InvalidInput));
    }

    #[test]
    fn shared_patch_covers_each_changed_byte_before_sending() {
        let expected = [17; PAYLOAD_BYTES];
        let mut replacement = expected;
        replacement[16..20].fill(42);
        replacement[64..67].fill(23);
        assert!(
            encode_shared_patch(&expected, &replacement, std::slice::from_ref(&(16..20))).is_err()
        );
        let (ranges, data) =
            encode_shared_patch(&expected, &replacement, &[16..20, 64..67]).unwrap();
        assert_eq!(ranges, ["16:4", "64:3"]);
        assert_eq!(data, [42, 42, 42, 42, 23, 23, 23]);
    }

    #[test]
    fn write_reply_requires_readback_and_return_fence() {
        let expected = [17; PAYLOAD_BYTES];
        let mut reply = b"VUMA-SHARED-WRITE/1\n1 2 2 1\n".to_vec();
        reply.extend_from_slice(&expected);
        assert!(verify_write_reply(&reply, 2, &expected).is_err());
        let mut reply = b"VUMA-SHARED-WRITE/1\n1 2 2 2\n".to_vec();
        reply.extend_from_slice(&expected);
        let receipt = verify_write_reply(&reply, 2, &expected).unwrap();
        assert_eq!(receipt.return_fence, 2);
        *reply.last_mut().unwrap() ^= 1;
        assert!(verify_write_reply(&reply, 2, &expected).is_err());
        let conflict = verify_write_reply(b"VUMA-SHARED-WRITE/1\nmismatch\n", 2, &expected);
        assert!(matches!(conflict, Err(e) if e.kind() == io::ErrorKind::InvalidData));
    }

    #[test]
    #[ignore = "requires two native processes and a D3D12 hardware adapter"]
    fn vuma_allocates_shares_and_retires_its_buffer() {
        let worker = std::env::var_os("VUMA_SHARED_WORKER").unwrap();
        let worker = Path::new(&worker);
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let resource = format!("Local\\VUMA-owned-buffer-{}-{id}", std::process::id());
        let fence = format!("Local\\VUMA-owned-fence-{}-{id}", std::process::id());
        let initial = std::array::from_fn(|i| ((i * 13 + 19) % 251) as u8);
        let denied =
            with_allocated_shared_buffer::<()>(worker, &resource, &fence, 0, &initial, |_| {
                panic!("a denied allocation must not publish ownership")
            });
        assert!(matches!(denied, Err(e) if e.kind() == io::ErrorKind::WouldBlock));
        let allocated = with_allocated_shared_buffer(
            worker,
            &resource,
            &fence,
            65536,
            &initial,
            |allocation| {
                assert_eq!(allocation.ready, 1);
                let result =
                    verify_shared_buffer(worker, &resource, &fence, allocation.ready, &initial)?;
                if std::env::var_os("VUMA_REQUIRE_DEBUG_LAYER").is_some() {
                    assert!(result.debug_layer && allocation.debug_layer);
                }
                assert_eq!(result.bytes_verified, PAYLOAD_BYTES);
                Ok(allocation.allocation_bytes)
            },
        )
        .unwrap();
        assert_eq!(allocated, 65536);
        let closed = verify_shared_buffer(worker, &resource, &fence, 1, &initial);
        assert!(closed
            .err()
            .unwrap()
            .to_string()
            .contains("Open named D3D12 handle"));
        let done = format!("{fence}-done");
        let premature = with_fenced_shared_buffer(
            worker,
            &resource,
            &fence,
            &done,
            65536,
            &initial,
            |_| Ok(()),
        );
        assert!(matches!(premature, Err(e) if e.kind() == io::ErrorKind::TimedOut));
        with_fenced_shared_buffer(
            worker,
            &resource,
            &fence,
            &done,
            65536,
            &initial,
            |allocation| {
                let replaced = [0x5a; PAYLOAD_BYTES];
                let result = replace_shared_buffer(
                    worker,
                    &resource,
                    &fence,
                    &done,
                    allocation.ready,
                    &initial,
                    &replaced,
                )?;
                assert_eq!(result.return_fence, 1);
                Ok(())
            },
        )
        .unwrap();
        let large: Vec<_> = (0..96 * 1024)
            .map(|i| ((i * 13 + 19) % 251) as u8)
            .collect();
        let denied = with_fenced_shared_buffer::<()>(
            worker,
            &resource,
            &fence,
            &done,
            65536,
            &large,
            |_| panic!("cap should deny the larger allocation"),
        );
        assert!(matches!(denied, Err(e) if e.kind() == io::ErrorKind::WouldBlock));
        with_fenced_shared_buffer(
            worker,
            &resource,
            &fence,
            &done,
            131072,
            &large,
            |allocation| {
                assert_eq!(allocation.allocation_bytes, 131072);
                let full = verify_shared_range(worker, &resource, &fence, 1, 0, &large)?;
                assert_eq!(full.bytes_verified, large.len());
                let interior =
                    verify_shared_range(worker, &resource, &fence, 1, 127, &large[127..9729])?;
                assert_eq!(interior.bytes_verified, 9602);
                let out_of_bounds = verify_shared_range(worker, &resource, &fence, 1, 1, &large);
                assert!(out_of_bounds.is_err());
                let tail_offset = large.len() - PAYLOAD_BYTES;
                for offset in [0, tail_offset] {
                    let expected = large[offset..offset + PAYLOAD_BYTES].try_into().unwrap();
                    let result = verify_shared_window(
                        worker,
                        &resource,
                        &fence,
                        1,
                        offset as u64,
                        expected,
                    )?;
                    assert_eq!(result.bytes_verified, PAYLOAD_BYTES);
                }
                let expected: &[u8; PAYLOAD_BYTES] = large[tail_offset..].try_into().unwrap();
                let mut updated = *expected;
                updated[..48].fill(0x5a);
                patch_shared_window(
                    worker,
                    SharedHandoff {
                        resource: &resource,
                        owner_fence: &fence,
                        return_fence: &done,
                        ready: 1,
                    },
                    tail_offset as u64,
                    expected,
                    &updated,
                    std::slice::from_ref(&(0..48)),
                )?;
                Ok(())
            },
        )
        .unwrap();
        with_fenced_shared_uav_buffer(
            worker,
            &resource,
            &fence,
            &done,
            65536,
            &initial,
            |allocation| {
                let replaced = [0x93; PAYLOAD_BYTES];
                let verified = replace_shared_buffer(
                    worker,
                    &resource,
                    &fence,
                    &done,
                    allocation.ready,
                    &initial,
                    &replaced,
                )?;
                assert_eq!(verified.bytes_verified, PAYLOAD_BYTES);
                Ok(())
            },
        )
        .unwrap();
        println!("sized VUMA allocation | logical_bytes=98304 | allocated_bytes=131072 | first_and_last_windows_verified | whole_and_interior_ranges_verified | retirement=verified");
        println!("VUMA-owned shared buffer | allocated_bytes={allocated} | consumer_verified=4096 | zero_cap=denied | release=verified | missing_consumer_fence=rejected | fenced_release=verified");
    }

    #[test]
    fn uav_allocation_rejects_small_payload_before_worker_start() {
        let result = with_fenced_shared_uav_buffer(
            Path::new("missing-worker"),
            "buffer",
            "ready",
            "done",
            65536,
            &[1, 2],
            |_| Ok(()),
        );
        assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::InvalidInput));
    }

    #[test]
    fn allocation_rejects_small_payload_before_worker_start() {
        let result = with_fenced_shared_buffer(
            Path::new("missing-worker"),
            "buffer",
            "ready",
            "done",
            65536,
            &[1, 2],
            |_| Ok(()),
        );
        assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::InvalidInput));
    }

    #[test]
    #[ignore = "requires native processes and a D3D12 hardware adapter"]
    fn allocation_pool_follows_two_live_gpu_buffers() {
        let worker = std::env::var_os("VUMA_SHARED_WORKER").unwrap();
        let worker = Path::new(&worker);
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let names = |slot| {
            ["resource", "producer", "consumer"]
                .map(|role| format!("Local\\VUMA-pool-{id}-{slot}-{role}"))
        };
        let first = names(0);
        let second = names(1);
        let third = names(2);
        let first_names = first.each_ref().map(String::as_str);
        let second_names = second.each_ref().map(String::as_str);
        let third_names = third.each_ref().map(String::as_str);
        let initial = [0x24; PAYLOAD_BYTES];
        let replacement = [0xa1; PAYLOAD_BYTES];
        let complete = |names: [&str; 3], entry: &SharedAllocation| -> io::Result<()> {
            let [resource, producer, consumer] = names;
            let result = replace_shared_buffer(
                worker,
                resource,
                producer,
                consumer,
                entry.ready,
                &initial,
                &replacement,
            )?;
            if std::env::var_os("VUMA_REQUIRE_DEBUG_LAYER").is_some() {
                assert!(entry.debug_layer && result.debug_layer);
            }
            assert_eq!(result.bytes_verified, PAYLOAD_BYTES);
            Ok(())
        };
        let pool = SharedAllocationPool::new(131072);
        pool.with_buffer(worker, first_names, 65536, &initial, |a| {
            assert_eq!(pool.used_bytes(), 65536);
            pool.with_uav_buffer(worker, second_names, 65536, &initial, |b| {
                assert_eq!(pool.used_bytes(), 131072);
                let denied = pool.with_buffer(worker, third_names, 65536, &initial, |_| Ok(()));
                assert!(matches!(denied, Err(e) if e.kind() == io::ErrorKind::WouldBlock));
                complete(second_names, b)
            })?;
            assert_eq!(pool.used_bytes(), 65536);
            pool.with_buffer(worker, third_names, 65536, &initial, |c| {
                complete(third_names, c)
            })?;
            complete(first_names, a)
        })
        .unwrap();
        assert_eq!(pool.used_bytes(), 0);

        let callback_failed = pool.with_buffer(worker, first_names, 65536, &initial, |a| {
            complete(first_names, a)?;
            Err::<(), _>(io::Error::new(
                io::ErrorKind::Interrupted,
                "client stopped after submission",
            ))
        });
        assert!(matches!(callback_failed, Err(e) if e.kind() == io::ErrorKind::Interrupted));
        assert_eq!(
            pool.used_bytes(),
            0,
            "a verified retirement returns the budget"
        );
        let missing = pool.with_buffer(worker, first_names, 65536, &initial, |_| Ok(()));
        assert!(matches!(missing, Err(e) if e.kind() == io::ErrorKind::TimedOut));
        assert_eq!(pool.used_bytes(), 65536);
        println!("shared pool | live_buffers=2 | peak_charge=131072 | denied_and_retried=verified | unconfirmed_charge=65536");
    }

    #[test]
    fn allocation_pool_counts_outstanding_reservations() {
        let pool = SharedAllocationPool::new(65536);
        pool.reserve(65536).unwrap();
        assert_eq!(pool.used_bytes(), 65536);
        assert!(matches!(pool.reserve(1), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
        assert_eq!(pool.used_bytes(), 65536);
        pool.release(65536);
        pool.reserve(1).unwrap();
        assert_eq!(pool.used_bytes(), 1);
    }

    #[test]
    #[ignore = "requires native processes and a D3D12 hardware adapter"]
    fn owned_buffer_migrates_while_another_process_uses_memory() {
        let worker = std::env::var_os("VUMA_SHARED_WORKER").unwrap();
        let worker = Path::new(&worker);
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let names = |slot| {
            ["buffer", "ready", "done"].map(|role| format!("Local\\VUMA-cycle-{id}-{slot}-{role}"))
        };
        let target = names(0);
        let other = names(1);
        let [buffer, producer, consumer] = target.each_ref().map(String::as_str);
        let [other_buffer, other_producer, other_consumer] = other.each_ref().map(String::as_str);
        let original = std::array::from_fn(|i| ((i * 13 + 19) % 251) as u8);
        let unrelated = [0x93; PAYLOAD_BYTES];
        let mut steps = 0;
        run_shared_migration_cycles(
            worker,
            [buffer, producer, consumer],
            65536,
            &original,
            2,
            |event| {
                match event {
                    SharedMigration::Ready(allocation) => {
                        assert_eq!((steps, allocation.ready), (0, 1));
                        let receipt = replace_shared_buffer(
                            worker, buffer, producer, consumer, 1, &original, &original,
                        )?;
                        if std::env::var_os("VUMA_REQUIRE_DEBUG_LAYER").is_some() {
                            assert!(allocation.debug_layer && receipt.debug_layer);
                        }
                    }
                    SharedMigration::Evicted { local_usage } => {
                        assert!(matches!(steps, 1 | 3));
                        println!("evicted buffer | reported_local_usage={local_usage}");
                        with_fenced_shared_buffer(
                            worker,
                            other_buffer,
                            other_producer,
                            other_consumer,
                            65536,
                            &unrelated,
                            |allocation| {
                                let outcome = replace_shared_buffer(
                                    worker,
                                    other_buffer,
                                    other_producer,
                                    other_consumer,
                                    allocation.ready,
                                    &unrelated,
                                    &unrelated,
                                )?;
                                assert_eq!(outcome.bytes_verified, PAYLOAD_BYTES);
                                Ok(())
                            },
                        )?;
                    }
                    SharedMigration::Restored { ready } => {
                        assert!(matches!((steps, ready), (2, 2) | (4, 3)));
                        let receipt = replace_shared_buffer(
                            worker, buffer, producer, consumer, ready, &original, &original,
                        )?;
                        assert_eq!(receipt.bytes_verified, PAYLOAD_BYTES);
                    }
                }
                steps += 1;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(steps, 5);

        let missing = run_shared_migration(
            worker,
            [buffer, producer, consumer],
            65536,
            &original,
            |event| {
                assert!(
                    matches!(event, SharedMigration::Ready(_)),
                    "must not evict before consumer completion"
                );
                Ok(())
            },
        );
        assert!(missing
            .err()
            .unwrap()
            .to_string()
            .contains("completed consumer fence"));
        println!("owned shared migration | evictions=2 | restored_bytes=8192 | independent_bytes=8192 | unconfirmed_eviction=rejected");
    }

    #[test]
    #[ignore = "requires a native D3D12 worker and hardware adapter"]
    fn placed_heap_plan_counts_overlapping_ranges_once() {
        let worker = std::env::var_os("VUMA_SHARED_WORKER").unwrap();
        let worker = Path::new(&worker);
        let placements = [(0, 131072), (65536, 131072)];
        let buffers = [(0, 65536)];
        let textures = [(65536, [32, 32])];
        match plan_placed_mixed_heap(worker, &buffers, &textures, u64::MAX) {
            Ok(bytes) => {
                assert!(bytes >= 65536 + 32 * 32 * 4);
                assert_eq!(
                    plan_placed_mixed_heap(worker, &buffers, &textures, bytes - 1)
                        .unwrap_err()
                        .kind(),
                    io::ErrorKind::WouldBlock
                );
                println!("VUMA mixed heap plan | heap_bytes={bytes} | smaller_cap_denied");
            }
            Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                println!("VUMA mixed heap plan | skipped | Resource Heap Tier 2 unavailable");
            }
            Err(error) => panic!("mixed heap planning failed: {error}"),
        }
        const LARGE: usize = 64 * 1024 * 1024;
        assert_eq!(
            plan_placed_buffer_heap(worker, &[(0, LARGE)], LARGE as u64).unwrap(),
            LARGE as u64
        );
        let heap_bytes = plan_placed_buffer_heap(worker, &placements, 196608).unwrap();
        assert_eq!(heap_bytes, 196608);
        if let Some(overlap) = std::env::var_os("VUMA_PLACED_OVERLAP_PROBE") {
            let result = run_worker(Path::new(&overlap), [&heap_bytes.to_string()], &[]).unwrap();
            let result = std::str::from_utf8(&result).unwrap();
            assert!(result.contains(&format!("heap_bytes={heap_bytes} | shared_bytes=65536 | imported_heap=1 | cross_process=1 | consumer_fence=2")));
            if std::env::var_os("VUMA_REQUIRE_DEBUG_LAYER").is_some() {
                assert!(result.contains("debug=1"));
            }
            print!("{result}");
            let pool = SharedAllocationPool::new(heap_bytes);
            let id = std::process::id();
            let names = ["heap", "done"].map(|role| format!("Local\\VUMA-heap-{id}-{role}"));
            let [heap, done] = names.each_ref().map(String::as_str);
            pool.with_placed_buffer_heap(
                worker,
                [heap, done],
                &placements,
                heap_bytes,
                |bytes, debug| {
                    assert_eq!(bytes, heap_bytes);
                    assert_eq!(pool.used_bytes(), heap_bytes);
                    if std::env::var_os("VUMA_REQUIRE_DEBUG_LAYER").is_some() {
                        assert!(debug);
                    }
                    run_worker(Path::new(&overlap), ["--lease", heap, done], &[])?;
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(pool.used_bytes(), 0);
            let persistent_pool = std::sync::Arc::new(SharedAllocationPool::new(heap_bytes));
            let lease = PersistentPlacedHeap::open(
                persistent_pool.clone(),
                worker,
                [heap, done],
                &placements,
                heap_bytes,
            )
            .unwrap();
            assert_eq!(lease.bytes, heap_bytes);
            assert_eq!(persistent_pool.used_bytes(), heap_bytes);
            run_worker(Path::new(&overlap), ["--lease", heap, done], &[]).unwrap();
            assert_eq!(persistent_pool.used_bytes(), heap_bytes);
            lease.retire().unwrap();
            assert_eq!(persistent_pool.used_bytes(), 0);
            let lease = PersistentPlacedHeap::open(
                persistent_pool.clone(),
                worker,
                [heap, done],
                &placements,
                heap_bytes,
            )
            .unwrap();
            assert_eq!(lease.retire().unwrap_err().kind(), io::ErrorKind::TimedOut);
            assert_eq!(persistent_pool.used_bytes(), heap_bytes);
            println!("VUMA persistent placed heap | imported_after_open | retirement_verified | unconfirmed_charge_retained");
            let incomplete = pool.with_placed_buffer_heap(
                worker,
                [heap, done],
                &placements,
                heap_bytes,
                |_, _| Ok(()),
            );
            assert_eq!(incomplete.unwrap_err().kind(), io::ErrorKind::TimedOut);
            assert_eq!(pool.used_bytes(), heap_bytes);
            println!("VUMA-owned placed heap | overlap_verified | retirement_verified | unconfirmed_charge_retained");
        }
        assert_eq!(
            plan_placed_buffer_heap(worker, &placements, 196607)
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(
            plan_placed_buffer_heap(worker, &[(1, 131072)], u64::MAX)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    #[ignore = "requires a native D3D12 worker and hardware adapter"]
    fn persistent_buffer_reuses_and_retires_after_fenced_writes() {
        let worker = std::env::var_os("VUMA_SHARED_WORKER").unwrap();
        let worker = Path::new(&worker);
        let id = std::process::id();
        let names =
            ["buffer", "ready", "done"].map(|role| format!("Local\\VUMA-persistent-{id}-{role}"));
        let names = names.each_ref().map(String::as_str);
        let pool = std::sync::Arc::new(SharedAllocationPool::new(65536));
        let original = [0x31; PAYLOAD_BYTES];
        let updated = [0x72; PAYLOAD_BYTES];
        let mut lease =
            PersistentSharedBuffer::open(pool.clone(), worker, names, 65536, &original).unwrap();
        assert_eq!(lease.ready(), 1);
        replace_shared_buffer(worker, names[0], names[1], names[2], 1, &original, &updated)
            .unwrap();
        assert_eq!(lease.reuse().unwrap(), 2);
        replace_shared_buffer(worker, names[0], names[1], names[2], 2, &updated, &updated).unwrap();
        lease.retire().unwrap();
        assert_eq!(pool.used_bytes(), 0);

        let lease =
            PersistentSharedBuffer::open(pool.clone(), worker, names, 65536, &original).unwrap();
        replace_shared_buffer(
            worker, names[0], names[1], names[2], 1, &original, &original,
        )
        .unwrap();
        drop(lease);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while pool.used_bytes() != 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(pool.used_bytes(), 0);

        let retirement_pool = std::sync::Arc::new(SharedAllocationPool::new(65536));
        let lease =
            PersistentSharedBuffer::open(retirement_pool.clone(), worker, names, 65536, &original)
                .unwrap();
        assert_eq!(lease.retire().unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_eq!(retirement_pool.used_bytes(), 65536);

        let abandoned_pool = std::sync::Arc::new(SharedAllocationPool::new(65536));
        let mut lease =
            PersistentSharedBuffer::open(abandoned_pool.clone(), worker, names, 65536, &original)
                .unwrap();
        let worker_thread = lease.thread.take().unwrap();
        drop(lease);
        assert_eq!(
            worker_thread.join().unwrap().unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        assert_eq!(abandoned_pool.used_bytes(), 65536);

        let mut lease =
            PersistentSharedBuffer::open(pool.clone(), worker, names, 65536, &original).unwrap();
        let error = lease.reuse().unwrap_err();
        assert!(error.to_string().contains("completed consumer fence"));
        assert_eq!(pool.used_bytes(), 65536);
        println!("persistent shader buffer | handoffs=2 | writes=preserved | unconfirmed_charge=retained");
    }

    #[test]
    #[ignore = "requires D3D12 hardware and the native shared worker"]
    fn two_owned_buffers_keep_distinct_data_through_nested_migration() {
        let worker = std::env::var_os("VUMA_SHARED_WORKER").unwrap();
        let worker = Path::new(&worker);
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let names = |slot| {
            ["buffer", "ready", "done"].map(|role| format!("Local\\VUMA-pair-{id}-{slot}-{role}"))
        };
        let outer = names(0);
        let inner = names(1);
        let outer_names = outer.each_ref().map(String::as_str);
        let inner_names = inner.each_ref().map(String::as_str);
        let outer_data = std::array::from_fn(|i| ((i * 13 + 19) % 251) as u8);
        let inner_data = std::array::from_fn(|i| ((i * 17 + 29) % 253) as u8);
        let verify = |[buffer, producer, consumer]: [&str; 3],
                      ready,
                      payload: &[u8; PAYLOAD_BYTES]|
         -> io::Result<()> {
            let receipt =
                replace_shared_buffer(worker, buffer, producer, consumer, ready, payload, payload)?;
            assert_eq!(receipt.bytes_verified, PAYLOAD_BYTES);
            if std::env::var_os("VUMA_REQUIRE_DEBUG_LAYER").is_some() {
                assert!(receipt.debug_layer);
            }
            Ok(())
        };
        let mut order = Vec::new();
        let pool = SharedAllocationPool::new(65536);
        pool.migrate_buffer(worker, outer_names, 65536, &outer_data, 1, |event| {
            match event {
                SharedMigration::Ready(allocation) => {
                    assert_eq!(pool.used_bytes(), 65536);
                    let denied =
                        pool.migrate_buffer(worker, inner_names, 65536, &inner_data, 1, |_| {
                            panic!("second buffer cannot be admitted while the first is resident")
                        });
                    assert_eq!(denied.unwrap_err().kind(), io::ErrorKind::WouldBlock);
                    verify(outer_names, allocation.ready, &outer_data)?;
                    order.push("outer ready");
                }
                SharedMigration::Evicted { .. } => {
                    order.push("outer evicted");
                    assert_eq!(pool.used_bytes(), 0);
                    pool.migrate_buffer(worker, inner_names, 65536, &inner_data, 1, |event| {
                        match event {
                            SharedMigration::Ready(allocation) => {
                                verify(inner_names, allocation.ready, &inner_data)?;
                                order.push("inner ready");
                            }
                            SharedMigration::Evicted { .. } => {
                                assert_eq!(pool.used_bytes(), 0);
                                order.push("inner evicted");
                            }
                            SharedMigration::Restored { ready } => {
                                assert_eq!(pool.used_bytes(), 65536);
                                verify(inner_names, ready, &inner_data)?;
                                order.push("inner restored");
                            }
                        }
                        Ok(())
                    })?;
                }
                SharedMigration::Restored { ready } => {
                    assert_eq!(pool.used_bytes(), 65536);
                    verify(outer_names, ready, &outer_data)?;
                    order.push("outer restored");
                }
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(pool.used_bytes(), 0);
        assert_eq!(
            order,
            [
                "outer ready",
                "outer evicted",
                "inner ready",
                "inner evicted",
                "inner restored",
                "outer restored",
            ]
        );
        pool.control_migration(
            worker,
            outer_names,
            65536,
            &outer_data,
            1,
            |event| match event {
                SharedMigration::Ready(allocation) => {
                    verify(outer_names, allocation.ready, &outer_data)?;
                    Ok(MigrationAction::Continue)
                }
                SharedMigration::Evicted { .. } => {
                    assert_eq!(pool.used_bytes(), 0);
                    Ok(MigrationAction::RetireEvicted)
                }
                SharedMigration::Restored { .. } => {
                    panic!("evicted retirement must skip restoration")
                }
            },
        )
        .unwrap();
        assert_eq!(pool.used_bytes(), 0);
        let reopened =
            verify_shared_range(worker, outer_names[0], outer_names[1], 1, 0, &outer_data);
        assert!(
            reopened.is_err(),
            "retirement must close the exported handles"
        );
        let mut calls = Vec::new();
        let third = names(2);
        let third_names = third.each_ref().map(String::as_str);
        let third_data = [0x73; PAYLOAD_BYTES];
        let descriptors = [
            SharedBufferRequest {
                names: outer_names,
                initial: &outer_data,
            },
            SharedBufferRequest {
                names: inner_names,
                initial: &inner_data,
            },
            SharedBufferRequest {
                names: third_names,
                initial: &third_data,
            },
        ];
        let payloads = [&outer_data, &inner_data, &third_data];
        let evictions = run_resident_buffers(
            worker,
            131072,
            &descriptors,
            &[0, 1, 0, 2, 0, 1, 2],
            |slot, ready| {
                calls.push((slot, ready));
                verify(descriptors[slot].names, ready, payloads[slot])
            },
        )
        .unwrap();
        assert_eq!(
            calls,
            [(0, 1), (1, 1), (0, 2), (2, 1), (0, 3), (1, 2), (2, 2)]
        );
        assert_eq!(
            evictions,
            [
                SharedEviction {
                    request: 3,
                    slot: 1
                },
                SharedEviction {
                    request: 5,
                    slot: 2
                },
                SharedEviction {
                    request: 6,
                    slot: 0
                },
            ]
        );
        let mut current = [outer_data, inner_data, third_data];
        let mut writes = 0;
        let evictions = run_writable_resident_buffers(
            worker,
            131072,
            &descriptors,
            &[0, 1, 2, 0, 0, 2, 1, 0, 2, 1, 2, 0],
            |slot, ready| {
                let [buffer, producer, consumer] = descriptors[slot].names;
                let next = current[slot].map(|byte| byte.wrapping_add(17));
                let receipt = replace_shared_buffer(
                    worker,
                    buffer,
                    producer,
                    consumer,
                    ready,
                    &current[slot],
                    &next,
                )?;
                assert_eq!(receipt.bytes_verified, PAYLOAD_BYTES);
                current[slot] = next;
                writes += 1;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(writes, 12);
        assert!(evictions.len() >= 6);
        println!(
            "writable shared residency | writes={writes} | confirmed_evictions={}",
            evictions.len()
        );
        println!("owned shared migration | buffers=2 | restored_bytes=8192 | shared_cap=65536 | denied_while_resident=verified");
    }

    #[test]
    #[ignore = "requires D3D12 hardware, the native shared worker and a compiled shader"]
    fn shader_writes_survive_shared_buffer_eviction() {
        let worker = std::env::var_os("VUMA_SHARED_WORKER").unwrap();
        let worker = Path::new(&worker);
        let shader = std::env::var_os("VUMA_SHARED_TEST_SHADER").unwrap();
        let id = std::process::id();
        let names = |slot| {
            ["buffer", "ready", "done"].map(|role| format!("Local\\VUMA-shader-{id}-{slot}-{role}"))
        };
        let first = names(0);
        let second = names(1);
        let initial = [vuma_core::workload::initial(), vec![0x67; PAYLOAD_BYTES]];
        let buffers = [
            SharedBufferRequest {
                names: first.each_ref().map(String::as_str),
                initial: &initial[0],
            },
            SharedBufferRequest {
                names: second.each_ref().map(String::as_str),
                initial: &initial[1],
            },
        ];
        let client = std::env::var_os("VUMA_SHARED_TEST_CLIENT").unwrap();
        let args = std::iter::once(shader.as_os_str()).chain(
            buffers
                .iter()
                .flat_map(|buffer| buffer.names.map(std::ffi::OsStr::new)),
        );
        let progress = AtomicU64::new(0);
        run_worker_conversation_with_progress(
            Path::new(&client),
            args,
            Some(&progress),
            |mut input, output| {
                let mut output = BufReader::new(output);
                let mut current = initial.clone();
                let completed = std::cell::Cell::new(0usize);
                let mut evictions = 0;
                let require_debug = std::env::var_os("VUMA_REQUIRE_DEBUG_LAYER").is_some();
                run_live_shader_residency(
                    worker,
                    65536,
                    &buffers,
                    || Ok((completed.get() < 68).then(|| completed.get() % 2)),
                    |slot, ready| {
                        let [resource, producer, consumer] = buffers[slot].names;
                        let prior = verify_shared_range(
                            worker,
                            resource,
                            producer,
                            ready,
                            0,
                            &current[slot],
                        )?;
                        assert_eq!(prior.bytes_verified, PAYLOAD_BYTES);
                        if require_debug {
                            assert!(prior.debug_layer);
                        }
                        let queue_fence = completed.get() + 1;
                        writeln!(input, "{slot} {ready}")?;
                        input.flush()?;
                        let line = shared_line(&mut output)?;
                        let expected = format!("dispatch {slot} {ready} {queue_fence} 1\n");
                        let without_debug = format!("dispatch {slot} {ready} {queue_fence} 0\n");
                        if line != expected.as_bytes()
                            && (require_debug || line != without_debug.as_bytes())
                        {
                            return Err(invalid_reply());
                        }
                        let next = vuma_core::workload::run_with_input(
                            vuma_core::Backend::Reference,
                            &current[slot],
                        )
                        .map_err(|error| io::Error::other(format!("{error:?}")))?
                        .output;
                        // The dispatch receipt follows GPU completion and release of the import.
                        // The scheduler cannot evict until this callback returns.
                        let updated =
                            verify_shared_range(worker, resource, consumer, ready, 0, &next)?;
                        assert_eq!(updated.bytes_verified, PAYLOAD_BYTES);
                        if require_debug {
                            assert!(updated.debug_layer);
                        }
                        current[slot] = next;
                        completed.set(queue_fence);
                        progress.fetch_add(1, Ordering::Relaxed);
                        Ok(())
                    },
                    |_| evictions += 1,
                )?;
                drop(input);
                assert!(output.fill_buf()?.is_empty());
                assert_eq!(completed.get(), 68);
                assert_eq!(evictions, 67);
                Ok(())
            },
        )
        .unwrap();
        println!("persistent shader client | processes=1 | queue_fence=68 | dispatches=136 | vuma_verified_bytes=557056 | confirmed_evictions=67");
    }

    #[test]
    #[ignore = "requires D3D12 hardware and the native shared worker"]
    fn groups_keep_requested_buffers_resident_and_admit_as_a_unit() {
        let worker = std::env::var_os("VUMA_SHARED_WORKER").unwrap();
        let worker = Path::new(&worker);
        let id = std::process::id();
        let names = [0, 1, 2].map(|slot| {
            ["buffer", "ready", "done"].map(|role| format!("Local\\VUMA-group-{id}-{slot}-{role}"))
        });
        let initial = [
            [0x17; PAYLOAD_BYTES],
            [0x53; PAYLOAD_BYTES],
            [0x89; PAYLOAD_BYTES],
        ];
        let buffers = [0, 1, 2].map(|slot| SharedBufferRequest {
            names: names[slot].each_ref().map(String::as_str),
            initial: &initial[slot],
        });
        let mut requests = [vec![0, 1], vec![0, 2], vec![1, 0]].into_iter();
        let mut fence_values = Vec::new();
        let mut evictions = Vec::new();
        run_live_shader_groups(
            worker,
            2 * 65536,
            &buffers,
            || Ok(requests.next()),
            |members| {
                fence_values.push(members.to_vec());
                // Verify every member is importable before completing any handoff.
                for member in members {
                    let [resource, producer, _] = buffers[member.slot].names;
                    let read = read_shared_range(
                        worker,
                        resource,
                        producer,
                        member.ready,
                        0,
                        PAYLOAD_BYTES,
                    )?;
                    assert_eq!(read.bytes, initial[member.slot]);
                }
                for member in members {
                    let [resource, producer, consumer] = buffers[member.slot].names;
                    let data = &initial[member.slot];
                    let receipt = replace_shared_buffer(
                        worker,
                        resource,
                        producer,
                        consumer,
                        member.ready,
                        data,
                        data,
                    )?;
                    if std::env::var_os("VUMA_REQUIRE_DEBUG_LAYER").is_some() {
                        assert!(receipt.debug_layer);
                    }
                }
                Ok(())
            },
            |eviction| evictions.push(eviction),
        )
        .unwrap();
        let member = |slot, ready| SharedGroupMember { slot, ready };
        assert_eq!(
            fence_values,
            [
                vec![member(0, 1), member(1, 1)],
                vec![member(0, 2), member(2, 1)],
                vec![member(1, 2), member(0, 3)],
            ]
        );
        assert_eq!(
            evictions,
            [
                SharedEviction {
                    request: 1,
                    slot: 1
                },
                SharedEviction {
                    request: 2,
                    slot: 2
                },
            ]
        );
        let denied = run_live_shader_groups(
            worker,
            65536,
            &buffers,
            || Ok(Some(vec![0, 1])),
            |_| panic!("group exceeds cap"),
            |_| panic!("cannot evict for a group that exceeds the cap"),
        );
        assert_eq!(denied.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        let duplicate = run_live_shader_groups(
            Path::new("missing-worker"),
            65536,
            &buffers,
            || Ok(Some(vec![0, 0])),
            |_| panic!("duplicate slot"),
            |_| panic!("invalid group must not evict"),
        );
        assert_eq!(duplicate.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        println!("shared groups | handoffs=6 | evictions=2 | oversized_group=rejected");
    }

    #[test]
    fn migration_requires_verified_restoration_before_second_handoff() {
        assert_eq!(parse_restored(b"restored 2 4096\n", 2, 4096).unwrap(), 2);
        assert!(parse_restored(b"restored 1 4096\n", 2, 4096).is_err());
        assert!(parse_restored(b"restored 2 4095\n", 2, 4096).is_err());
    }

    #[test]
    fn fenced_allocation_requires_consumer_completion() {
        assert!(verify_retirement(b"retired 1\n").is_ok());
        assert!(
            matches!(verify_retirement(b"consumer-incomplete\n"), Err(e) if e.kind() == io::ErrorKind::TimedOut)
        );
        assert!(verify_retirement(b"retired 0\n").is_err());
    }

    #[test]
    fn allocation_receipt_checks_limit_and_completion() {
        let reply = b"local 65536 67108864 0 1 1";
        assert!(parse_allocation(reply, 65535).is_err());
        assert_eq!(
            parse_allocation(reply, 65536).unwrap().allocation_bytes,
            65536
        );
        assert!(parse_allocation(b"local 65536 67108864 0 1 0", 65536).is_err());
        assert!(
            matches!(parse_allocation(b"denied", 0), Err(e) if e.kind() == io::ErrorKind::WouldBlock)
        );
    }

    #[test]
    fn rejects_empty_or_overflowed_shared_span_before_spawning() {
        let missing = Path::new("missing-worker");
        for (offset, expected) in [(0, &[][..]), (u64::MAX, &[1, 2][..])] {
            let result = verify_shared_range(missing, "buffer", "ready", 1, offset, expected);
            assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::InvalidInput));
        }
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
