// SPDX-License-Identifier: MPL-2.0

use crate::{Access, Backend, Error, Runtime, Side, Transfers, PAGE_SIZE};

pub const PAYLOAD_BYTES: usize = 4096;

pub struct Sample {
    pub output: Vec<u8>,
    pub transfers: Transfers,
    pub committed_bytes: usize,
}

pub fn initial() -> Vec<u8> {
    (0..PAYLOAD_BYTES)
        .map(|index| (index % 251) as u8)
        .collect()
}

pub fn expected() -> Vec<u8> {
    (0..PAYLOAD_BYTES)
        .map(|index| {
            let initial = (index % 251) as u8;
            let after_first = if index < 2048 {
                initial.wrapping_add(1)
            } else {
                initial
            };
            if (1024..3072).contains(&index) {
                after_first ^ 0xa5
            } else {
                after_first
            }
        })
        .collect()
}

pub fn run(backend: Backend) -> Result<Sample, Error> {
    let input = initial();
    run_with_input(backend, &input)
}

pub fn run_with_input(backend: Backend, input: &[u8]) -> Result<Sample, Error> {
    if input.len() != PAYLOAD_BYTES {
        return Err(Error::InvalidSize);
    }
    let mut runtime = Runtime::new(backend);
    let allocation = runtime.reserve(PAYLOAD_BYTES as u64, PAGE_SIZE as u64)?;
    let page = runtime.create_page()?;
    runtime.map(allocation, 0, page, Access::ReadWrite)?;
    let mut data = vec![0; PAYLOAD_BYTES];

    runtime.write(Side::Cpu, allocation, 0, input)?;
    runtime.read(Side::Gpu, allocation, 0, &mut data)?;
    if data != input {
        return Err(Error::VerificationFailed);
    }
    for value in &mut data[..2048] {
        *value = value.wrapping_add(1);
    }
    runtime.write(Side::Gpu, allocation, 0, &data[..2048])?;
    let mut second_read = vec![0; PAYLOAD_BYTES];
    runtime.read(Side::Gpu, allocation, 0, &mut second_read)?;
    if second_read != data {
        return Err(Error::VerificationFailed);
    }
    for value in &mut second_read[1024..3072] {
        *value ^= 0xa5;
    }
    runtime.write(Side::Gpu, allocation, 1024, &second_read[1024..3072])?;
    runtime.read(Side::Cpu, allocation, 0, &mut data)?;
    let sample = Sample {
        output: data,
        transfers: runtime.transfers(),
        committed_bytes: runtime.committed_bytes(),
    };
    runtime.release(allocation)?;
    runtime.destroy_page(page)?;
    Ok(sample)
}

pub fn compare() -> Result<[(Backend, Sample); 3], Error> {
    let reference = run(Backend::Reference)?;
    let eager = run(Backend::Eager)?;
    let lazy = run(Backend::Lazy)?;
    if reference.output != expected()
        || eager.output != reference.output
        || lazy.output != reference.output
    {
        return Err(Error::VerificationFailed);
    }
    Ok([
        (Backend::Reference, reference),
        (Backend::Eager, eager),
        (Backend::Lazy, lazy),
    ])
}
