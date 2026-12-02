// SPDX-License-Identifier: MPL-2.0

use std::{error::Error, time::Instant};
use vuma_core::{Access, Backend, DirtyTracking, Runtime, Side, PAGE_SIZE};

const PAGES: usize = 128;
const PAGE: u64 = PAGE_SIZE as u64;
const PAYLOAD: [u8; 64] = [0x5a; 64];

pub fn run(iterations: usize, raw: bool) -> Result<(), Box<dyn Error>> {
    if raw {
        println!("workload,tracking,iteration,pages,write_ns,sync_ns,uploads,upload_bytes");
    }
    for (name, through_alias, second) in [
        ("direct_contiguous", false, 128),
        ("direct_disjoint", false, PAGE - PAYLOAD.len() as u64),
        ("alias_disjoint", true, PAGE - PAYLOAD.len() as u64),
    ] {
        for (strategy, policy) in [
            ("interval", DirtyTracking::Interval),
            ("bitmap4k", DirtyTracking::Bitmap4KiB),
            ("exact8", DirtyTracking::ExactRanges),
        ] {
            let mut timings = Vec::new();
            for iteration in 0..iterations + 10 {
                let (write, sync, count, bytes) = sample(policy, through_alias, second)?;
                if iteration < 10 {
                    continue;
                }
                if raw {
                    println!(
                        "{name},{strategy},{},{PAGES},{write},{sync},{count},{bytes}",
                        iteration - 9
                    );
                }
                timings.push((write, sync, count, bytes));
            }
            if !raw {
                let (_, _, count, bytes) = timings[0];
                println!(
                    "{name} {strategy} | write median={} ns/page | sync median={} ns/page | uploads/batch={count} | upload bytes/batch={bytes}",
                    median(timings.iter().map(|t| t.0).collect()) / PAGES as u128,
                    median(timings.iter().map(|t| t.1).collect()) / PAGES as u128,
                );
            }
        }
    }
    Ok(())
}

fn median(mut values: Vec<u128>) -> u128 {
    values.sort_unstable();
    values[(values.len() - 1) / 2]
}

fn sample(
    policy: DirtyTracking,
    through_alias: bool,
    second: u64,
) -> Result<(u128, u128, u64, u64), Box<dyn Error>> {
    let mut runtime = Runtime::with_dirty_tracking(Backend::Lazy, policy);
    let primary = runtime.reserve(PAGES as u64 * PAGE, PAGE)?;
    let alias = runtime.reserve(PAGES as u64 * PAGE, PAGE)?;
    let zeros = [0; PAGE_SIZE];
    let mut expected = zeros;
    expected[..PAYLOAD.len()].copy_from_slice(&PAYLOAD);
    expected[second as usize..second as usize + PAYLOAD.len()].copy_from_slice(&PAYLOAD);
    for index in 0..PAGES {
        let offset = index as u64 * PAGE;
        let page = runtime.create_page()?;
        runtime.map(primary, offset, page, Access::ReadWrite)?;
        runtime.map(alias, offset, page, Access::ReadWrite)?;
        runtime.write(Side::Cpu, primary, offset, &zeros)?;
        runtime.read(Side::Gpu, primary, offset, &mut [0])?;
    }
    let before = runtime.transfers();
    let writer = if through_alias { alias } else { primary };
    let start = Instant::now();
    for index in 0..PAGES {
        let offset = index as u64 * PAGE;
        runtime.write(Side::Cpu, primary, offset, &PAYLOAD)?;
        runtime.write(Side::Cpu, writer, offset + second, &PAYLOAD)?;
    }
    let write = start.elapsed().as_nanos();
    let start = Instant::now();
    let mut byte = [0];
    for index in 0..PAGES {
        runtime.read(Side::Gpu, primary, index as u64 * PAGE, &mut byte)?;
        std::hint::black_box(byte);
    }
    let sync = start.elapsed().as_nanos();
    let after = runtime.transfers();
    let mut actual = zeros;
    for index in 0..PAGES {
        runtime.read(Side::Gpu, alias, index as u64 * PAGE, &mut actual)?;
        if actual != expected {
            return Err("dirty tracking benchmark produced incorrect data".into());
        }
    }
    Ok((
        write,
        sync,
        after.uploads - before.uploads,
        after.upload_bytes - before.upload_bytes,
    ))
}
