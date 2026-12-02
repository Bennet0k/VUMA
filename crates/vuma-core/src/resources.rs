// SPDX-License-Identifier: MPL-2.0

use crate::{
    next_id, Access, Allocation, Error, ExternalError, PhysicalPageId, Runtime, Side, PAGE_SIZE,
};

/// A checked reference to a runtime-owned sparse buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferId {
    slot: usize,
    generation: u64,
}

struct Buffer {
    generation: u64,
    allocation: Allocation,
}

#[derive(Default)]
pub(crate) struct Registry {
    slots: Vec<Option<Buffer>>,
    free: Vec<usize>,
}

impl Registry {
    fn insert(&mut self, generation: u64, allocation: Allocation) -> BufferId {
        let buffer = Some(Buffer {
            generation,
            allocation,
        });
        let slot = if let Some(slot) = self.free.pop() {
            self.slots[slot] = buffer;
            slot
        } else {
            let slot = self.slots.len();
            self.slots.push(buffer);
            slot
        };
        BufferId { slot, generation }
    }

    fn allocation(&self, id: BufferId) -> Result<Allocation, Error> {
        self.slots
            .get(id.slot)
            .and_then(Option::as_ref)
            .filter(|buffer| buffer.generation == id.generation)
            .map(|buffer| buffer.allocation)
            .ok_or(Error::UnknownResource)
    }

    fn remove(&mut self, id: BufferId) {
        self.slots[id.slot] = None;
        self.free.push(id.slot);
    }
}

impl Runtime {
    /// Reserve a sparse buffer. Pages are explicitly mapped by the caller.
    pub fn create_buffer(&mut self, size: u64) -> Result<BufferId, Error> {
        let generation = next_id()?;
        let allocation = self.reserve(size, PAGE_SIZE as u64)?;
        Ok(self.buffers.insert(generation, allocation))
    }

    /// Release the virtual range and its mappings. Physical page ownership
    /// stays with the caller, including pages that have additional aliases.
    pub fn destroy_buffer(&mut self, buffer: BufferId) -> Result<(), Error> {
        let allocation = self.buffers.allocation(buffer)?;
        self.release(allocation)?;
        self.buffers.remove(buffer);
        Ok(())
    }

    pub fn map_buffer_page(
        &mut self,
        buffer: BufferId,
        offset: u64,
        page: PhysicalPageId,
        access: Access,
    ) -> Result<(), Error> {
        self.map(self.buffers.allocation(buffer)?, offset, page, access)
    }

    pub fn unmap_buffer_page(&mut self, buffer: BufferId, offset: u64) -> Result<(), Error> {
        self.unmap(self.buffers.allocation(buffer)?, offset)
    }

    pub fn read_buffer(
        &mut self,
        side: Side,
        buffer: BufferId,
        offset: u64,
        output: &mut [u8],
    ) -> Result<(), Error> {
        self.read(side, self.buffers.allocation(buffer)?, offset, output)
    }

    pub fn write_buffer(
        &mut self,
        side: Side,
        buffer: BufferId,
        offset: u64,
        data: &[u8],
    ) -> Result<(), Error> {
        self.write(side, self.buffers.allocation(buffer)?, offset, data)
    }

    /// Forward one checked buffer span to a synchronous external backend.
    pub fn transform_buffer<T, E>(
        &mut self,
        buffer: BufferId,
        offset: u64,
        len: usize,
        operation: impl FnOnce(&mut [u8]) -> Result<T, E>,
    ) -> Result<T, ExternalError<E>> {
        let allocation = self
            .buffers
            .allocation(buffer)
            .map_err(ExternalError::Memory)?;
        self.transform_external(allocation, offset, len, operation)
    }
}
