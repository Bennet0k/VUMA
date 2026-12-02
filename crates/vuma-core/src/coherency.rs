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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Transfers {
    pub uploads: u64,
    pub readbacks: u64,
    pub upload_bytes: u64,
    pub readback_bytes: u64,
}

#[derive(Default)]
pub(crate) struct Page {
    cpu: Option<Box<[u8]>>,
    gpu: Option<Box<[u8]>>,
    dirty: Option<(Side, Range<usize>)>,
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
        match self.data(side) {
            Some(data) => output.copy_from_slice(&data[range]),
            None => output.fill(0),
        }
    }

    pub fn write(
        &mut self,
        backend: Backend,
        side: Side,
        range: Range<usize>,
        bytes: &[u8],
        counters: &mut Transfers,
    ) {
        let side = canonical_side(backend, side);
        if let Some((owner, dirty)) = &self.dirty {
            if *owner != side {
                if range.start <= dirty.start && range.end >= dirty.end {
                    self.dirty = None;
                } else {
                    self.sync_to(side, counters);
                }
            }
        }
        storage(self.data_mut(side))[range.clone()].copy_from_slice(bytes);
        if backend == Backend::Reference {
            return;
        }

        let dirty = match self.dirty.take() {
            Some((_, previous)) => previous.start.min(range.start)..previous.end.max(range.end),
            None => range,
        };
        self.dirty = Some((side, dirty));
        if backend == Backend::Eager {
            let other = if side == Side::Cpu {
                Side::Gpu
            } else {
                Side::Cpu
            };
            self.sync_to(other, counters);
        }
    }

    fn sync_to(&mut self, side: Side, counters: &mut Transfers) {
        let Some((owner, range)) = &self.dirty else {
            return;
        };
        if *owner == side {
            return;
        }
        let bytes = range.len() as u64;
        match side {
            Side::Cpu => {
                let source = self.gpu.as_ref().expect("dirty source exists");
                storage(&mut self.cpu)[range.clone()].copy_from_slice(&source[range.clone()]);
                counters.readbacks += 1;
                counters.readback_bytes += bytes;
            }
            Side::Gpu => {
                let source = self.cpu.as_ref().expect("dirty source exists");
                storage(&mut self.gpu)[range.clone()].copy_from_slice(&source[range.clone()]);
                counters.uploads += 1;
                counters.upload_bytes += bytes;
            }
        }
        self.dirty = None;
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
