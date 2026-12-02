// SPDX-License-Identifier: MPL-2.0

use std::{error::Error, path::Path, time::Instant};
use vuma_core::{workload, Backend};
use vuma_d3d12::queues::{Queue, SessionPool, MAX_BATCHES};

pub fn run(worker: &Path, shader: &Path, samples: usize) -> Result<(), Box<dyn Error>> {
    if !(1..MAX_BATCHES).contains(&samples) {
        return Err("expected 1 to 31 measured samples".into());
    }
    let queue = Queue::default();
    let pool = SessionPool::new(worker, shader)?;
    println!("sample,mode,elapsed_ns,bytes_verified,debug_layer");
    // Interleave both paths and alternate the order. The first pair warms both
    // paths and is checked for correctness without contributing a sample.
    for sample in 0..=samples {
        let batch: [[u8; workload::PAYLOAD_BYTES]; 2] = [sample * 2 + 1, sample * 2 + 2]
            .map(|seed| std::array::from_fn(|i| ((i * seed + seed) % 251) as u8));
        let paths = if sample.is_multiple_of(2) {
            [false, true]
        } else {
            [true, false]
        };
        for pooled in paths {
            let start = Instant::now();
            let receipt = if pooled {
                let mut lease = pool.try_lease()?;
                if lease.generation() != 1 {
                    return Err("benchmark worker rotated during the sample set".into());
                }
                lease.submit(&batch)?
            } else {
                let mut fresh = queue.try_open(worker, shader)?;
                let receipt = fresh.submit(&batch)?;
                fresh.finish()?;
                receipt
            };
            let elapsed = start.elapsed().as_nanos();
            for (input, output) in batch.iter().zip(&receipt.outputs) {
                if workload::run_with_input(Backend::Reference, input)?.output != *output {
                    return Err(vuma_core::Error::VerificationFailed.into());
                }
            }
            if sample != 0 {
                let mode = if pooled {
                    "reused-worker"
                } else {
                    "fresh-worker"
                };
                println!(
                    "{sample},{mode},{elapsed},{},{}",
                    2 * workload::PAYLOAD_BYTES,
                    receipt.debug_layer
                );
            }
        }
    }
    pool.shutdown()?;
    Ok(())
}
