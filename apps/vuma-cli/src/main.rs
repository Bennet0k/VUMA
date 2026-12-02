// SPDX-License-Identifier: MPL-2.0

mod hardware;
mod queue_benchmark;

use std::{env, error::Error, process::ExitCode};
use vuma_core::{workload, PAGE_SIZE};

fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [cmd] if cmd == "info" => println!(
            "VUMA {} | logical page: {PAGE_SIZE} bytes | simulated GPU operations",
            env!("CARGO_PKG_VERSION")
        ),
        [cmd] if cmd == "doctor" => {
            println!(
                "Host: {}/{} | runtime: CPU-only simulation",
                env::consts::OS,
                env::consts::ARCH
            );
            workload::compare()?;
            println!("Synthetic coherency check: PASS");
        }
        [cmd] if cmd == "workload" => report(false)?,
        [cmd, flag] if cmd == "workload" && flag == "--json" => report(true)?,
        [cmd, worker, shader] if cmd == "gpu-workload" => {
            hardware::run(worker.as_ref(), shader.as_ref())?
        }
        [cmd, worker] if cmd == "gpu-sparse" => hardware::run_sparse(worker.as_ref(), false)?,
        [cmd, worker, flag] if cmd == "gpu-sparse" && flag == "--committed" => {
            hardware::run_sparse(worker.as_ref(), true)?
        }
        [cmd, worker] if cmd == "gpu-sparse-live" => hardware::run_sparse_live(worker.as_ref(), false)?,
        [cmd, worker, flag] if cmd == "gpu-sparse-live" && flag == "--committed" => {
            hardware::run_sparse_live(worker.as_ref(), true)?
        }
        [cmd, worker] if cmd == "gpu-sparse-pool" => hardware::run_sparse_pool(worker.as_ref(), false)?,
        [cmd, worker, flag] if cmd == "gpu-sparse-pool" && flag == "--committed" => {
            hardware::run_sparse_pool(worker.as_ref(), true)?
        }
        [cmd, worker, flags @ ..] if cmd == "gpu-sparse-session" => {
            let committed = flags.iter().any(|flag| flag == "--committed");
            let json = flags.iter().any(|flag| flag == "--json");
            if flags.len() != usize::from(committed) + usize::from(json) {
                return Err("expected optional --committed and --json flags".into());
            }
            hardware::run_sparse_session(worker.as_ref(), committed, json)?
        }
        [cmd, worker] if cmd == "gpu-dirty-copy" => hardware::run_dirty_copy(worker.as_ref(), None)?,
        [cmd, worker, failure] if cmd == "gpu-dirty-copy" => {
            hardware::run_dirty_copy(worker.as_ref(), Some(failure.as_ref()))?
        }
        [cmd, worker] if cmd == "gpu-dirty-session" => {
            hardware::run_dirty_session(worker.as_ref(), None)?
        }
        [cmd, worker, failure] if cmd == "gpu-dirty-session" => {
            hardware::run_dirty_session(worker.as_ref(), Some(failure.as_ref()))?
        }
        [cmd, worker] if cmd == "gpu-residency-session" => {
            hardware::run_residency_session(worker.as_ref(), false, false)?
        }
        [cmd, worker, flag] if cmd == "gpu-residency-session" && flag == "--json" => {
            hardware::run_residency_session(worker.as_ref(), true, false)?
        }
        [cmd, worker] if cmd == "gpu-texture" => hardware::run_texture(worker.as_ref())?,
        [cmd, worker] if cmd == "gpu-texture-bc1" => hardware::run_texture_bc1(worker.as_ref())?,
        [cmd, worker] if cmd == "gpu-texture-bc1-mips" => hardware::run_texture_bc1_mips(worker.as_ref())?,
        [cmd, worker] if cmd == "gpu-texture-mips" => hardware::run_texture_mips(worker.as_ref())?,
        [cmd, worker] if cmd == "gpu-residency-watch" => {
            hardware::run_residency_session(worker.as_ref(), false, true)?
        }
        [cmd, worker, flag] if cmd == "gpu-residency-watch" && flag == "--json" => {
            hardware::run_residency_session(worker.as_ref(), true, true)?
        }
        [cmd, worker, cap] if cmd == "gpu-residency" => {
            hardware::run_residency(worker.as_ref(), cap.parse()?)?
        }
        [cmd, worker, pinned] if cmd == "gpu-adaptive" => {
            let (victim, debug) = vuma_d3d12::residency::exercise_admission(worker.as_ref(), pinned.parse()?)?;
            println!("PASS | pinned={pinned} victim={victim} | fences=3 | bytes_verified=24576 | debug_layer={}", if debug { "enabled" } else { "unavailable" });
        }
        [cmd, worker] if cmd == "gpu-residency-mixed" => hardware::run_residency_mixed(worker.as_ref(), false)?,
        [cmd, worker, flag] if cmd == "gpu-residency-mixed" && flag == "--staged" => {
            hardware::run_residency_mixed(worker.as_ref(), true)?
        }
        [cmd, worker, pinned, cap] if cmd == "gpu-adaptive" => {
            hardware::run_adaptive(worker.as_ref(), pinned.parse()?, cap.parse()?)?
        }
        [cmd, worker, shader] if cmd == "gpu-queues" => {
            hardware::run_queues(worker.as_ref(), shader.as_ref(), false)?
        }
        [cmd, worker, shader, flag] if cmd == "gpu-queues" && flag == "--json" => {
            hardware::run_queues(worker.as_ref(), shader.as_ref(), true)?
        }
        [cmd, worker, shader, samples] if cmd == "gpu-benchmark-queue-pool" => {
            queue_benchmark::run(worker.as_ref(), shader.as_ref(), samples.parse()?)?
        }
        [cmd, worker, shader, blocks] if cmd == "gpu-queue-wide" => {
            hardware::run_queue_wide(worker.as_ref(), shader.as_ref(), blocks.parse()?, false)?
        }
        [cmd, worker, shader, blocks, flag] if cmd == "gpu-queue-wide" && flag == "--common-start" => {
            hardware::run_queue_wide(worker.as_ref(), shader.as_ref(), blocks.parse()?, true)?
        }
        [cmd, worker, shader] if cmd == "gpu-queue-live" => {
            hardware::run_queue_live(worker.as_ref(), shader.as_ref(), 3, false)?
        }
        [cmd, worker, shader, batches, flag] if cmd == "gpu-queue-live" && flag == "--json" => {
            hardware::run_queue_live(worker.as_ref(), shader.as_ref(), batches.parse()?, true)?
        }
        [cmd, worker, shader] if cmd == "gpu-queue-session" => {
            hardware::run_queue_session(worker.as_ref(), shader.as_ref(), 2)?
        }
        [cmd, worker, shader, batches] if cmd == "gpu-queue-session" => {
            hardware::run_queue_session(worker.as_ref(), shader.as_ref(), batches.parse()?)?
        }
        [] => report(false)?,
        _ => return Err(
            "Usage: vuma-cli [info | doctor | workload [--json] | gpu-workload <worker> <shader> | gpu-sparse <worker> [--committed] | gpu-sparse-live <worker> [--committed] | gpu-sparse-pool <worker> [--committed] | gpu-sparse-session <worker> [--committed] [--json] | gpu-dirty-copy <worker> [failure-worker] | gpu-dirty-session <worker> [failure-worker] | gpu-texture <worker> | gpu-texture-bc1 <worker> | gpu-texture-bc1-mips <worker> | gpu-texture-mips <worker> | gpu-residency <worker> <local-cap-bytes> | gpu-residency-session <worker> [--json] | gpu-residency-watch <worker> [--json] | gpu-residency-mixed <worker> [--staged] | gpu-adaptive <worker> <pinned-index> [local-cap-bytes] | gpu-queues <worker> <shader> [--json] | gpu-benchmark-queue-pool <worker> <shader> <samples> | gpu-queue-wide <worker> <shader> <blocks> [--common-start] | gpu-queue-live <worker> <shader> [<batches> --json] | gpu-queue-session <worker> <shader> [batches]]"
                .into(),
        ),
    }
    Ok(())
}

fn report(json: bool) -> Result<(), Box<dyn Error>> {
    let results = workload::compare()?;
    if json {
        print!(
            r#"{{"schema":1,"version":"{}","mode":"simulated","correct":true,"payload_bytes":{},"results":["#,
            env!("CARGO_PKG_VERSION"),
            workload::PAYLOAD_BYTES
        );
    } else {
        println!("Simulated GPU workload | {} payload bytes | verified against reference and expected bytes", workload::PAYLOAD_BYTES);
        println!(
            "{:<12} {:>8} {:>9} {:>12} {:>14} {:>15}",
            "Backend", "Uploads", "Readbacks", "Upload bytes", "Readback bytes", "Backing bytes"
        );
    }
    for (index, (backend, sample)) in results.iter().enumerate() {
        let t = sample.transfers;
        if json {
            if index != 0 {
                print!(",");
            }
            print!(
                r#"{{"backend":"{}","uploads":{},"readbacks":{},"upload_bytes":{},"readback_bytes":{},"committed_bytes":{}}}"#,
                backend.name(),
                t.uploads,
                t.readbacks,
                t.upload_bytes,
                t.readback_bytes,
                sample.committed_bytes
            );
        } else {
            println!(
                "{:<12} {:>8} {:>9} {:>12} {:>14} {:>15}",
                backend.name(),
                t.uploads,
                t.readbacks,
                t.upload_bytes,
                t.readback_bytes,
                sample.committed_bytes
            );
        }
    }
    if json {
        println!("]}}");
    }
    Ok(())
}

fn main() -> ExitCode {
    if let Err(error) = run() {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
