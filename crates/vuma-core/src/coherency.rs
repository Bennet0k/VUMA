// SPDX-License-Identifier: MPL-2.0

use crate::PAGE_SIZE;
use std::ops::Range;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Backend {
    Reference,
    Eager,
    Lazy,
}

impl Backend {
    pub fn name(self) -> &'static str {
        match self {
            Self::Reference => "reference",
            Self::Eager => "eager",
            Self::Lazy => "lazy",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Side {
    Cpu,
    Gpu,
}

impl Side {
    fn other(self) -> Self {
        match self {
            Self::Cpu => Self::Gpu,
            Self::Gpu => Self::Cpu,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Transfers {
    pub uploads: u64,
    pub readbacks: u64,
    pub upload_bytes: u64,
    pub readback_bytes: u64,
}

/// Dirty representation for the two shadow backends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DirtyTracking {
    #[default]
    Interval,
    Bitmap4KiB,
    /// Track up to eight exact runs before collapsing to a bounding interval.
    ExactRanges,
}

const CHUNK: usize = 4096;
const _: () = assert!(PAGE_SIZE == 16 * CHUNK);

enum Dirty {
    Interval(Range<usize>),
    Bitmap(u16),
    ExactSingle(Range<usize>),
    Exact(Box<ExactRuns>),
}

const MAX_EXACT_RUNS: usize = 8;

struct ExactRuns {
    spans: [(usize, usize); MAX_EXACT_RUNS],
    len: usize,
}

impl ExactRuns {
    fn from_pair(mut first: Range<usize>, mut second: Range<usize>) -> Self {
        if first.start > second.start {
            std::mem::swap(&mut first, &mut second);
        }
        let mut spans = [(0, 0); MAX_EXACT_RUNS];
        spans[0] = (first.start, first.end);
        spans[1] = (second.start, second.end);
        Self { spans, len: 2 }
    }

    fn bounds(&self) -> Range<usize> {
        self.spans[0].0..self.spans[self.len - 1].1
    }

    fn mark(&mut self, range: Range<usize>) -> Result<(), Range<usize>> {
        let spans = &self.spans[..self.len];
        let first = spans.partition_point(|&(_, end)| end < range.start);
        let last = first + spans[first..].partition_point(|&(start, _)| start <= range.end);
        let (start, end) = if first == last {
            if self.len == MAX_EXACT_RUNS {
                let bounds = self.bounds();
                return Err(bounds.start.min(range.start)..bounds.end.max(range.end));
            }
            (range.start, range.end)
        } else {
            (
                spans[first].0.min(range.start),
                spans[last - 1].1.max(range.end),
            )
        };
        self.spans.copy_within(last..self.len, first + 1);
        self.spans[first] = (start, end);
        self.len = self.len + 1 - (last - first);
        Ok(())
    }
}

impl Dirty {
    fn mark(tracking: DirtyTracking, previous: Option<Self>, range: Range<usize>) -> Self {
        match (tracking, previous) {
            (DirtyTracking::Interval, Some(Self::Interval(old))) => {
                Self::Interval(old.start.min(range.start)..old.end.max(range.end))
            }
            (DirtyTracking::Interval, None) => Self::Interval(range),
            (DirtyTracking::ExactRanges, previous) => Self::mark_exact(previous, range),
            (DirtyTracking::Bitmap4KiB, previous) => {
                let old = match previous {
                    Some(Self::Bitmap(bits)) => bits,
                    None => 0,
                    _ => unreachable!("tracking policy is fixed for the runtime"),
                };
                let first = range.start / CHUNK;
                let last = (range.end - 1) / CHUNK;
                let mask = ((1u32 << (last - first + 1)) - 1) << first;
                Self::Bitmap(old | mask as u16)
            }
            _ => unreachable!("tracking policy is fixed for the runtime"),
        }
    }

    #[inline(never)]
    fn mark_exact(previous: Option<Self>, range: Range<usize>) -> Self {
        match previous {
            None => Self::ExactSingle(range),
            Some(Self::ExactSingle(old)) => {
                if old.end < range.start || range.end < old.start {
                    Self::Exact(Box::new(ExactRuns::from_pair(old, range)))
                } else {
                    Self::ExactSingle(old.start.min(range.start)..old.end.max(range.end))
                }
            }
            Some(Self::Exact(mut runs)) => match runs.mark(range) {
                Ok(()) => Self::Exact(runs),
                Err(bounds) => Self::Interval(bounds),
            },
            Some(Self::Interval(old)) => {
                Self::Interval(old.start.min(range.start)..old.end.max(range.end))
            }
            Some(Self::Bitmap(_)) => unreachable!("tracking policy is fixed for the runtime"),
        }
    }
    fn covered_by(&self, range: &Range<usize>) -> bool {
        let (start, end) = match self {
            Self::Interval(dirty) | Self::ExactSingle(dirty) => (dirty.start, dirty.end),
            Self::Exact(runs) => {
                let bounds = runs.bounds();
                (bounds.start, bounds.end)
            }
            Self::Bitmap(bits) => (
                bits.trailing_zeros() as usize * CHUNK,
                (u16::BITS - bits.leading_zeros()) as usize * CHUNK,
            ),
        };
        range.start <= start && end <= range.end
    }

    fn copy_runs(&self, mut copy: impl FnMut(Range<usize>)) {
        match self {
            Self::Interval(range) | Self::ExactSingle(range) => copy(range.clone()),
            Self::Exact(runs) => {
                for &(start, end) in &runs.spans[..runs.len] {
                    copy(start..end);
                }
            }
            Self::Bitmap(bits) => {
                let mut bits = *bits;
                while bits != 0 {
                    let first = bits.trailing_zeros();
                    let end = first + (bits >> first).trailing_ones();
                    copy(first as usize * CHUNK..end as usize * CHUNK);
                    bits &= !(((1u32 << end) - 1) as u16);
                }
            }
        }
    }
}

/// Latest completed write represented in full by each copy of a physical page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageEpochs {
    pub cpu: u64,
    pub gpu: u64,
}

impl PageEpochs {
    fn get(self, side: Side) -> u64 {
        match side {
            Side::Cpu => self.cpu,
            Side::Gpu => self.gpu,
        }
    }

    fn set(&mut self, side: Side, epoch: u64) {
        match side {
            Side::Cpu => self.cpu = epoch,
            Side::Gpu => self.gpu = epoch,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Policy {
    pub backend: Backend,
    pub tracking: DirtyTracking,
}

#[derive(Default)]
pub(crate) struct Page {
    cpu: Option<Box<[u8]>>,
    gpu: Option<Box<[u8]>>,
    dirty: Option<Dirty>,
    pub epochs: PageEpochs,
    pub mappings: usize,
}

impl Page {
    pub fn read(
        &mut self,
        backend: Backend,
        side: Side,
        range: Range<usize>,
        output: &mut [u8],
        counters: &mut Transfers,
    ) {
        let side = canonical_side(backend, side);
        self.sync_to(side, counters);
        self.copy_bytes(side, range, output);
    }

    pub fn read_latest(&self, range: Range<usize>, output: &mut [u8]) {
        let side = if self.epochs.gpu > self.epochs.cpu {
            Side::Gpu
        } else {
            Side::Cpu
        };
        self.copy_bytes(side, range, output);
    }

    fn copy_bytes(&self, side: Side, range: Range<usize>, output: &mut [u8]) {
        match self.data(side) {
            Some(data) => output.copy_from_slice(&data[range]),
            None => output.fill(0),
        }
    }

    pub fn write(
        &mut self,
        policy: Policy,
        side: Side,
        range: Range<usize>,
        bytes: &[u8],
        epoch: u64,
        counters: &mut Transfers,
    ) {
        let side = canonical_side(policy.backend, side);
        if self.epochs.get(side) < self.epochs.get(side.other()) {
            let dirty = self.dirty.as_ref().expect("stale copy has dirty runs");
            if dirty.covered_by(&range) {
                self.dirty = None;
            } else {
                self.sync_to(side, counters);
            }
        }
        storage(self.data_mut(side))[range.clone()].copy_from_slice(bytes);
        self.epochs.set(side, epoch);
        if policy.backend == Backend::Reference {
            self.epochs.set(side.other(), epoch);
            return;
        }

        self.dirty = Some(Dirty::mark(policy.tracking, self.dirty.take(), range));
        if policy.backend == Backend::Eager {
            self.sync_to(side.other(), counters);
        }
    }

    pub fn sync_external<T, E>(
        &mut self,
        destination: Side,
        counters: &mut Transfers,
        operation: impl FnOnce(&[Range<usize>], &[u8]) -> Result<T, E>,
    ) -> Result<Option<T>, E> {
        let source = destination.other();
        if self.epochs.get(destination) >= self.epochs.get(source) {
            return Ok(None);
        }
        let dirty = self.dirty.as_ref().expect("stale copy has dirty runs");
        let mut ranges = Vec::new();
        dirty.copy_runs(|range| ranges.push(range));
        let backing = self.data(source).expect("dirty source exists");
        let receipt = operation(&ranges, backing)?;
        self.sync_to(destination, counters);
        Ok(Some(receipt))
    }

    fn sync_to(&mut self, side: Side, counters: &mut Transfers) {
        let epoch = self.epochs.get(side.other());
        if self.epochs.get(side) >= epoch {
            return;
        }
        let dirty = self.dirty.take().expect("stale copy has dirty runs");
        let (source, destination, count, bytes) = match side {
            Side::Cpu => (
                &self.gpu,
                &mut self.cpu,
                &mut counters.readbacks,
                &mut counters.readback_bytes,
            ),
            Side::Gpu => (
                &self.cpu,
                &mut self.gpu,
                &mut counters.uploads,
                &mut counters.upload_bytes,
            ),
        };
        let source = source.as_ref().expect("dirty source exists");
        let destination = storage(destination);
        dirty.copy_runs(|range| {
            destination[range.clone()].copy_from_slice(&source[range.clone()]);
            *count += 1;
            *bytes += range.len() as u64;
        });
        self.epochs.set(side, epoch);
    }

    fn data(&self, side: Side) -> Option<&[u8]> {
        match side {
            Side::Cpu => self.cpu.as_deref(),
            Side::Gpu => self.gpu.as_deref(),
        }
    }

    fn data_mut(&mut self, side: Side) -> &mut Option<Box<[u8]>> {
        match side {
            Side::Cpu => &mut self.cpu,
            Side::Gpu => &mut self.gpu,
        }
    }

    pub fn committed_bytes(&self) -> usize {
        (usize::from(self.cpu.is_some()) + usize::from(self.gpu.is_some())) * PAGE_SIZE
    }
}

fn canonical_side(backend: Backend, side: Side) -> Side {
    if backend == Backend::Reference {
        Side::Cpu
    } else {
        side
    }
}

fn storage(data: &mut Option<Box<[u8]>>) -> &mut [u8] {
    data.get_or_insert_with(|| vec![0; PAGE_SIZE].into_boxed_slice())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{hint::black_box, time::Instant};

    #[test]
    #[ignore = "release microbenchmark; run explicitly outside the normal test suite"]
    fn profile_dirty_marks() {
        const PAIRS: usize = 200_000;
        println!("workload,tracking,iteration,pairs,elapsed_ns");
        for (workload, second) in [("contiguous", 128), ("disjoint", PAGE_SIZE - 64)] {
            for (name, policy) in [
                ("interval", DirtyTracking::Interval),
                ("bitmap4k", DirtyTracking::Bitmap4KiB),
                ("exact8", DirtyTracking::ExactRanges),
            ] {
                for iteration in 0..=30 {
                    let start = Instant::now();
                    for _ in 0..PAIRS {
                        let first = Dirty::mark(black_box(policy), None, black_box(0..64));
                        black_box(Dirty::mark(
                            black_box(policy),
                            Some(first),
                            black_box(second..second + 64),
                        ));
                    }
                    let nanos = start.elapsed().as_nanos();
                    if iteration != 0 {
                        println!("{workload},{name},{iteration},{PAIRS},{nanos}");
                    }
                }
            }
        }
    }
}
