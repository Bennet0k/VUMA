// SPDX-License-Identifier: MPL-2.0

#![forbid(unsafe_code)]

mod address;
mod coherency;
mod resources;
pub mod texture;
pub mod workload;

pub use address::{Access, Allocation, GuestAddress, PhysicalPageId, Translation, PAGE_SIZE};
pub use coherency::{Backend, DirtyTracking, PageEpochs, Side, Transfers};
pub use resources::BufferId;

use std::collections::BTreeMap;
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidSize,
    InvalidAlignment,
    Overflow,
    UnknownAllocation,
    UnknownPage,
    UnknownResource,
    OutOfBounds,
    Unmapped,
    AlreadyMapped,
    PageInUse,
    ReadOnly,
    CrossPage,
    VerificationFailed,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for Error {}

#[derive(Debug)]
pub enum ExternalError<E> {
    Memory(Error),
    Backend(E),
}

impl<E: fmt::Display> fmt::Display for ExternalError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Memory(error) => write!(formatter, "{error}"),
            Self::Backend(error) => write!(formatter, "{error}"),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for ExternalError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Memory(error) => Some(error),
            Self::Backend(error) => Some(error),
        }
    }
}

pub struct Runtime {
    policy: coherency::Policy,
    space: address::AddressSpace,
    pages: BTreeMap<PhysicalPageId, coherency::Page>,
    buffers: resources::Registry,

    transfers: Transfers,
    epoch: u64,
}

impl Runtime {
    pub fn new(backend: Backend) -> Self {
        Self::with_dirty_tracking(backend, DirtyTracking::default())
    }

    pub fn with_dirty_tracking(backend: Backend, tracking: DirtyTracking) -> Self {
        Self {
            policy: coherency::Policy { backend, tracking },
            space: address::AddressSpace::default(),
            pages: BTreeMap::new(),
            buffers: resources::Registry::default(),

            transfers: Transfers::default(),
            epoch: 0,
        }
    }

    pub fn reserve(&mut self, size: u64, alignment: u64) -> Result<Allocation, Error> {
        self.space.reserve(size, alignment)
    }

    pub fn create_page(&mut self) -> Result<PhysicalPageId, Error> {
        let id = PhysicalPageId(next_id()?);

        self.pages.insert(id, coherency::Page::default());
        Ok(id)
    }

    pub fn map(
        &mut self,
        allocation: Allocation,
        offset: u64,
        page: PhysicalPageId,
        access: Access,
    ) -> Result<(), Error> {
        let backing = self.pages.get_mut(&page).ok_or(Error::UnknownPage)?;
        self.space.map(allocation, offset, page, access)?;
        backing.mappings += 1;
        Ok(())
    }

    pub fn unmap(&mut self, allocation: Allocation, offset: u64) -> Result<(), Error> {
        let page = self.space.unmap(allocation, offset)?;
        self.pages
            .get_mut(&page)
            .expect("mapped page exists")
            .mappings -= 1;
        Ok(())
    }

    pub fn release(&mut self, allocation: Allocation) -> Result<(), Error> {
        let pages = self.space.release(allocation)?;
        for page in pages {
            self.pages
                .get_mut(&page)
                .expect("mapped page exists")
                .mappings -= 1;
        }
        Ok(())
    }

    pub fn destroy_page(&mut self, page: PhysicalPageId) -> Result<(), Error> {
        if self.pages.get(&page).ok_or(Error::UnknownPage)?.mappings != 0 {
            return Err(Error::PageInUse);
        }
        self.pages.remove(&page);
        Ok(())
    }

    pub fn translate(
        &self,
        allocation: Allocation,
        address: GuestAddress,
    ) -> Result<Translation, Error> {
        let offset = address
            .0
            .checked_sub(allocation.base().0)
            .ok_or(Error::OutOfBounds)?;
        self.space.translate(allocation, offset)
    }

    pub fn read(
        &mut self,
        side: Side,
        allocation: Allocation,
        offset: u64,
        output: &mut [u8],
    ) -> Result<(), Error> {
        let spans = self.space.spans(allocation, offset, output.len(), false)?;
        let mut cursor = 0;
        for (page, range) in spans {
            let end = cursor + range.len();
            self.pages.get_mut(&page).expect("mapped page exists").read(
                self.policy.backend,
                side,
                range,
                &mut output[cursor..end],
                &mut self.transfers,
            );
            cursor = end;
        }
        Ok(())
    }

    pub fn write(
        &mut self,
        side: Side,
        allocation: Allocation,
        offset: u64,
        data: &[u8],
    ) -> Result<(), Error> {
        let spans = self.space.spans(allocation, offset, data.len(), true)?;
        // Reserve every epoch before applying any write, even if a span aliases an earlier page.
        self.epoch
            .checked_add(spans.len() as u64)
            .ok_or(Error::Overflow)?;
        let mut cursor = 0;
        for (page, range) in spans {
            let end = cursor + range.len();
            self.epoch += 1;
            self.pages
                .get_mut(&page)
                .expect("mapped page exists")
                .write(
                    self.policy,
                    side,
                    range,
                    &data[cursor..end],
                    self.epoch,
                    &mut self.transfers,
                );
            cursor = end;
        }
        Ok(())
    }

    pub fn transfers(&self) -> Transfers {
        self.transfers
    }

    /// Transform a writable range contained in one logical page with a synchronous backend.
    ///
    /// The backend receives staging bytes from the authoritative copy. It must return
    /// success only after any external work has finished and the complete readback
    /// is available. The runtime publishes a new CPU epoch only on success.
    /// External transfer counters are owned by the backend.
    pub fn transform_external<T, E>(
        &mut self,
        allocation: Allocation,
        offset: u64,
        len: usize,
        operation: impl FnOnce(&mut [u8]) -> Result<T, E>,
    ) -> Result<T, ExternalError<E>> {
        let spans = self
            .space
            .spans(allocation, offset, len, true)
            .map_err(ExternalError::Memory)?;
        let [(id, range)] = spans.as_slice() else {
            let error = if spans.is_empty() {
                Error::InvalidSize
            } else {
                Error::CrossPage
            };
            return Err(ExternalError::Memory(error));
        };
        let epoch = self
            .epoch
            .checked_add(1)
            .ok_or(ExternalError::Memory(Error::Overflow))?;
        let page = self.pages.get_mut(id).expect("mapped page exists");
        let mut staging = vec![0; len];
        page.read_latest(range.clone(), &mut staging);
        let receipt = operation(&mut staging).map_err(ExternalError::Backend)?;
        page.write(
            self.policy,
            Side::Cpu,
            range.clone(),
            &staging,
            epoch,
            &mut self.transfers,
        );
        self.epoch = epoch;
        Ok(receipt)
    }

    /// Hand the authoritative bytes and dirty runs to a blocking external copy.
    /// The caller must report success only after all runs are confirmed. The
    /// CPU reference shadow and epoch are updated together after success.
    /// If the destination is already current, the operation is skipped.
    pub fn sync_external<T, E>(
        &mut self,
        id: PhysicalPageId,
        destination: Side,
        operation: impl FnOnce(&[std::ops::Range<usize>], &[u8]) -> Result<T, E>,
    ) -> Result<Option<T>, ExternalError<E>> {
        self.pages
            .get_mut(&id)
            .ok_or(ExternalError::Memory(Error::UnknownPage))?
            .sync_external(destination, &mut self.transfers, operation)
            .map_err(ExternalError::Backend)
    }
    /// Observe copy freshness without synchronizing. All aliases share these epochs.
    pub fn page_epochs(&self, page: PhysicalPageId) -> Result<PageEpochs, Error> {
        self.pages
            .get(&page)
            .map(|p| p.epochs)
            .ok_or(Error::UnknownPage)
    }

    pub fn committed_bytes(&self) -> usize {
        self.pages
            .values()
            .map(coherency::Page::committed_bytes)
            .sum()
    }
}

fn next_id() -> Result<u64, Error> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    NEXT_ID
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .map_err(|_| Error::Overflow)
}
