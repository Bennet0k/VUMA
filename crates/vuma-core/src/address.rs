// SPDX-License-Identifier: MPL-2.0

use crate::Error;
use std::{collections::BTreeMap, ops::Range};

pub const PAGE_SIZE: usize = 64 * 1024;
const PAGE: u64 = PAGE_SIZE as u64;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct GuestAddress(pub u64);

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct PhysicalPageId(pub(crate) u64);

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct AllocationId(u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Allocation {
    id: AllocationId,
    base: GuestAddress,
    size: u64,
}

impl Allocation {
    pub fn base(self) -> GuestAddress {
        self.base
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    ReadOnly,
    ReadWrite,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Translation {
    pub page: PhysicalPageId,
    pub offset: usize,
    pub access: Access,
}

struct Reservation {
    allocation: Allocation,
    reserved: Range<u64>,
    mappings: BTreeMap<u64, (PhysicalPageId, Access)>,
}

#[derive(Default)]
pub(crate) struct AddressSpace {
    next_address: u64,
    free: BTreeMap<u64, u64>,

    reservations: BTreeMap<AllocationId, Reservation>,
}

impl AddressSpace {
    pub fn reserve(&mut self, size: u64, alignment: u64) -> Result<Allocation, Error> {
        if size == 0 {
            return Err(Error::InvalidSize);
        }
        if alignment < PAGE || !alignment.is_power_of_two() {
            return Err(Error::InvalidAlignment);
        }
        let span = align_up(size, PAGE)?;
        let reused = self.free.iter().find_map(|(&start, &limit)| {
            let base = align_up(start, alignment).ok()?;
            let end = base.checked_add(span)?;
            (end <= limit).then_some((start, limit, base, end))
        });
        let (start, base, end) = if let Some((_, _, base, end)) = reused {
            (base, base, end)
        } else {
            let start = self.next_address.max(PAGE);
            let base = align_up(start, alignment)?;
            (start, base, base.checked_add(span).ok_or(Error::Overflow)?)
        };
        let allocation = Allocation {
            id: AllocationId(crate::next_id()?),
            base: GuestAddress(base),
            size,
        };

        if let Some((start, limit, _, _)) = reused {
            self.free.remove(&start);
            if start < base {
                self.free.insert(start, base);
            }
            if end < limit {
                self.free.insert(end, limit);
            }
        } else {
            self.next_address = end;
        }
        self.reservations.insert(
            allocation.id,
            Reservation {
                allocation,
                reserved: start..end,
                mappings: BTreeMap::new(),
            },
        );
        Ok(allocation)
    }

    fn reservation(&self, allocation: Allocation) -> Result<&Reservation, Error> {
        self.reservations
            .get(&allocation.id)
            .filter(|entry| entry.allocation == allocation)
            .ok_or(Error::UnknownAllocation)
    }

    fn mapping_entries(
        &mut self,
        allocation: Allocation,
        offset: u64,
    ) -> Result<&mut BTreeMap<u64, (PhysicalPageId, Access)>, Error> {
        self.reservation(allocation)?;
        if offset >= allocation.size {
            return Err(Error::OutOfBounds);
        }
        if !offset.is_multiple_of(PAGE) {
            return Err(Error::InvalidAlignment);
        }
        Ok(&mut self
            .reservations
            .get_mut(&allocation.id)
            .expect("validated allocation")
            .mappings)
    }

    pub fn map(
        &mut self,
        allocation: Allocation,
        offset: u64,
        page: PhysicalPageId,
        access: Access,
    ) -> Result<(), Error> {
        use std::collections::btree_map::Entry;
        match self.mapping_entries(allocation, offset)?.entry(offset) {
            Entry::Vacant(entry) => {
                entry.insert((page, access));
                Ok(())
            }
            Entry::Occupied(_) => Err(Error::AlreadyMapped),
        }
    }

    pub fn unmap(&mut self, allocation: Allocation, offset: u64) -> Result<PhysicalPageId, Error> {
        self.mapping_entries(allocation, offset)?
            .remove(&offset)
            .map(|(page, _)| page)
            .ok_or(Error::Unmapped)
    }

    pub fn release(
        &mut self,
        allocation: Allocation,
    ) -> Result<impl Iterator<Item = PhysicalPageId>, Error> {
        self.reservation(allocation)?;
        let reservation = self
            .reservations
            .remove(&allocation.id)
            .expect("validated allocation");
        self.reclaim(reservation.reserved.start, reservation.reserved.end);
        Ok(reservation.mappings.into_values().map(|(page, _)| page))
    }

    fn reclaim(&mut self, mut start: u64, mut end: u64) {
        if let Some((&previous, &limit)) = self.free.range(..start).next_back() {
            debug_assert!(limit <= start);
            if limit == start {
                self.free.remove(&previous);
                start = previous;
            }
        }
        if let Some((&next, &limit)) = self.free.range(start..).next() {
            debug_assert!(next >= end);
            if next == end {
                self.free.remove(&next);
                end = limit;
            }
        }
        if end == self.next_address {
            self.next_address = start;
        } else {
            self.free.insert(start, end);
        }
    }

    pub fn translate(&self, allocation: Allocation, offset: u64) -> Result<Translation, Error> {
        let reservation = self.reservation(allocation)?;
        if offset >= allocation.size {
            return Err(Error::OutOfBounds);
        }
        let within = offset % PAGE;
        let &(page, access) = reservation
            .mappings
            .get(&(offset - within))
            .ok_or(Error::Unmapped)?;
        Ok(Translation {
            page,
            offset: within as usize,
            access,
        })
    }

    pub fn spans(
        &self,
        allocation: Allocation,
        mut offset: u64,
        len: usize,
        write: bool,
    ) -> Result<Vec<(PhysicalPageId, Range<usize>)>, Error> {
        self.reservation(allocation)?;
        let end = offset.checked_add(len as u64).ok_or(Error::Overflow)?;
        if end > allocation.size {
            return Err(Error::OutOfBounds);
        }
        let mut spans = Vec::new();
        while offset < end {
            let translation = self.translate(allocation, offset)?;
            if write && translation.access == Access::ReadOnly {
                return Err(Error::ReadOnly);
            }
            let count = (end - offset).min((PAGE_SIZE - translation.offset) as u64);
            spans.push((
                translation.page,
                translation.offset..translation.offset + count as usize,
            ));
            offset += count;
        }
        Ok(spans)
    }
}

fn align_up(value: u64, alignment: u64) -> Result<u64, Error> {
    Ok(value.checked_add(alignment - 1).ok_or(Error::Overflow)? & !(alignment - 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reservations_validate_alignment_and_overflow() {
        let mut space = AddressSpace::default();
        assert_eq!(space.reserve(0, PAGE), Err(Error::InvalidSize));
        assert_eq!(space.reserve(1, PAGE + 1), Err(Error::InvalidAlignment));
        assert_eq!(space.reserve(u64::MAX, PAGE), Err(Error::Overflow));
        let first = space.reserve(PAGE + 1, 4 * PAGE).unwrap();
        let second = space.reserve(1, PAGE).unwrap();
        assert_eq!(first.base().0 % (4 * PAGE), 0);
        assert_eq!(second.base().0 - first.base().0, 2 * PAGE);
    }

    #[test]
    fn splits_aligned_reuse_ranges_and_coalesces_both_neighbors() {
        let mut space = AddressSpace::default();
        let original = space.reserve(6 * PAGE, PAGE).unwrap();
        let occupied = space.reserve(1, PAGE).unwrap();
        assert_eq!(occupied.base().0, 7 * PAGE);
        assert_eq!(space.release(original).unwrap().count(), 0);

        let centered = space.reserve(1, 4 * PAGE).unwrap();
        assert_eq!(centered.base().0, 4 * PAGE);
        let left = space.reserve(2 * PAGE, PAGE).unwrap();
        assert_eq!(left.base().0, PAGE);

        assert_eq!(space.release(left).unwrap().count(), 0);
        assert_eq!(space.release(centered).unwrap().count(), 0);
        let merged = space.reserve(6 * PAGE, PAGE).unwrap();
        assert_eq!(merged.base(), original.base());
        assert_ne!(merged, original);
        assert_eq!(space.translate(original, 0), Err(Error::UnknownAllocation));
        assert_eq!(space.translate(merged, 0), Err(Error::Unmapped));
    }

    #[test]
    fn dropping_the_tail_reclaims_alignment_padding_for_a_larger_reservation() {
        let mut space = AddressSpace::default();
        let first = space.reserve(PAGE, PAGE).unwrap();
        let aligned = space.reserve(PAGE, 8 * PAGE).unwrap();
        assert_eq!(aligned.base().0, 8 * PAGE);
        assert_eq!(space.release(aligned).unwrap().count(), 0);
        let larger = space.reserve(16 * PAGE, PAGE).unwrap();
        assert_eq!(larger.base().0, first.base().0 + PAGE);
        assert_eq!(space.translate(aligned, 0), Err(Error::UnknownAllocation));
    }

    #[test]
    fn fixed_seed_reservation_churn_has_no_live_overlaps() {
        let mut space = AddressSpace::default();
        let mut live: Vec<(Allocation, Range<u64>)> = Vec::new();
        let mut state = 0x5caab173_u64;
        for _ in 0..4096 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            if !live.is_empty() && (live.len() == 64 || state & 3 == 0) {
                let (allocation, _) = live.swap_remove((state as usize) % live.len());
                assert_eq!(space.release(allocation).unwrap().count(), 0);
                assert_eq!(
                    space.translate(allocation, 0),
                    Err(Error::UnknownAllocation)
                );
            } else {
                let size = 1 + (state >> 8) % (8 * PAGE);
                let alignment = PAGE << ((state >> 4) & 3);
                let allocation = space.reserve(size, alignment).unwrap();
                let base = allocation.base().0;
                let end = base + align_up(size, PAGE).unwrap();
                assert!(base.is_multiple_of(alignment));
                assert!(live
                    .iter()
                    .all(|(_, occupied)| occupied.end <= base || end <= occupied.start));
                live.push((allocation, base..end));
            }
        }
        for (allocation, _) in live {
            assert_eq!(space.release(allocation).unwrap().count(), 0);
        }
        assert!(space.free.is_empty());
        assert_eq!(space.next_address, PAGE);
    }
}
