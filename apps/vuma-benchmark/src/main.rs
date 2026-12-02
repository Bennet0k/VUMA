// SPDX-License-Identifier: MPL-2.0

use std::{env, error::Error, hint::black_box, time::Instant};
use vuma_core::{workload, Backend};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1).peekable();
    let dirty = args.next_if(|argument| argument == "dirty").is_some();
    let iterations: usize = args.next().as_deref().unwrap_or("200").parse()?;
    let raw = match args.next().as_deref() {
        None => false,
        Some("--raw") if args.next().is_none() => true,
        _ => return Err("Usage: vuma-benchmark [dirty] [iterations [--raw]]".into()),
    };
    if !(1..=1_000_000).contains(&iterations) {
        return Err("iterations must be between 1 and 1000000".into());
    }
    if dirty {
        return dirty::run(iterations, raw);
    }
    let verified = workload::compare()?;
    if raw {
        println!("mode,backend,iteration,elapsed_ns,uploads,readbacks,upload_bytes,readback_bytes,committed_bytes");
    } else {
        println!(
            "Simulated GPU workload | {iterations} samples per backend | 20 warm-ups per backend"
        );
    }
    for (backend, sample) in verified {
        let times = measure(backend, &sample.output, iterations)?;
        let t = sample.transfers;
        if raw {
            for (index, elapsed) in times.iter().enumerate() {
                println!(
                    "simulated,{},{},{},{},{},{},{},{}",
                    backend.name(),
                    index + 1,
                    elapsed,
                    t.uploads,
                    t.readbacks,
                    t.upload_bytes,
                    t.readback_bytes,
                    sample.committed_bytes
                );
            }
        } else {
            let mut sorted = times;
            sorted.sort_unstable();
            let p = |percent: u128| {
                sorted[((sorted.len() as u128 * percent).div_ceil(100) - 1) as usize]
            };
            println!("{} median={} ns p95={} ns p99={} ns uploads={} readbacks={} upload_bytes={} readback_bytes={}", backend.name(), p(50), p(95), p(99), t.uploads, t.readbacks, t.upload_bytes, t.readback_bytes);
        }
    }
    Ok(())
}

fn measure(
    backend: Backend,
    expected: &[u8],
    iterations: usize,
) -> Result<Vec<u128>, Box<dyn Error>> {
    for _ in 0..20 {
        black_box(workload::run(backend)?);
    }
    let mut times = Vec::new();
    for _ in 0..iterations {
        let start = Instant::now();
        let sample = black_box(workload::run(backend)?);
        times.push(start.elapsed().as_nanos());
        if sample.output != expected {
            return Err("result differs from reference".into());
        }
    }
    Ok(times)
}
mod dirty;
