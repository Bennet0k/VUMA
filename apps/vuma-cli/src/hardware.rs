// SPDX-License-Identifier: MPL-2.0

use std::{error::Error, io, path::Path};
use vuma_core::{workload, Access, Backend, Runtime, Side, PAGE_SIZE};

pub fn run(worker: &Path, shader: &Path) -> Result<(), Box<dyn Error>> {
    let len = workload::PAYLOAD_BYTES;
    let [(_, reference), _, (_, simulated)] = workload::compare()?;

    let mut runtime = Runtime::new(Backend::Lazy);
    let allocation = runtime.create_buffer(len as u64)?;
    let page = runtime.create_page()?;
    runtime.map_buffer_page(allocation, 0, page, Access::ReadWrite)?;
    runtime.write_buffer(Side::Cpu, allocation, 0, &workload::initial())?;
    let before = runtime.page_epochs(page)?;
    let completion = runtime.transform_buffer(allocation, 0, len, |staging| {
        let completion = vuma_d3d12::execute(worker, shader, staging)?;
        if staging != reference.output {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "hardware output differs from CPU Reference",
            ));
        }
        Ok(completion)
    })?;
    let after = runtime.page_epochs(page)?;
    let mut output = vec![0; len];
    runtime.read_buffer(Side::Cpu, allocation, 0, &mut output)?;
    if output != reference.output || after.cpu != before.cpu + 1 || after.gpu != before.gpu {
        return Err(vuma_core::Error::VerificationFailed.into());
    }

    println!(
        "Hardware D3D12 | adapter={} | debug_layer={} | completed_fence={}",
        completion.adapter,
        if completion.debug_layer {
            "enabled"
        } else {
            "unavailable"
        },
        completion.fence
    );
    println!("Hardware transfers | uploads={} upload_bytes={} dispatches={} readbacks={} readback_bytes={}",
        completion.uploads, completion.upload_bytes, completion.dispatches, completion.readbacks, completion.readback_bytes);
    let counts = simulated.transfers;
    println!(
        "Simulated Lazy transfers | uploads={} upload_bytes={} readbacks={} readback_bytes={}",
        counts.uploads, counts.upload_bytes, counts.readbacks, counts.readback_bytes
    );
    println!(
        "PASS | {len} bytes match CPU Reference | host epoch {} -> {} after verified readback",
        before.cpu, after.cpu
    );
    Ok(())
}

pub fn run_sparse(worker: &Path, force_committed: bool) -> Result<(), Box<dyn Error>> {
    use vuma_d3d12::sparse::{self, Layout};
    const LEN: usize = workload::PAYLOAD_BYTES;
    const PAGE: u64 = PAGE_SIZE as u64;
    let layout = Layout {
        first_a: 1,
        live_b: 2,
        remapped_a: 3,
    };
    let offsets =
        [layout.first_a, layout.live_b, layout.remapped_a].map(|tile| u64::from(tile) * PAGE);
    let inputs: [[u8; LEN]; 3] =
        [13, 31, 47].map(|seed| std::array::from_fn(|i| ((i * seed + seed) % 251) as u8));

    let mut runtime = Runtime::new(Backend::Lazy);
    let a = runtime.create_buffer(4 * PAGE)?;
    let b = runtime.create_buffer(4 * PAGE)?;
    let a_page = runtime.create_page()?;
    let b_page = runtime.create_page()?;
    runtime.map_buffer_page(a, offsets[0], a_page, Access::ReadWrite)?;
    runtime.map_buffer_page(b, offsets[1], b_page, Access::ReadWrite)?;
    for (allocation, offset, input) in [(a, offsets[0], &inputs[0]), (b, offsets[1], &inputs[1])] {
        runtime.write_buffer(Side::Cpu, allocation, offset, input)?;
    }
    let mut staged = [[0; LEN]; 2];
    runtime.read_buffer(Side::Cpu, a, offsets[0], &mut staged[0])?;
    runtime.read_buffer(Side::Cpu, b, offsets[1], &mut staged[1])?;
    let result = sparse::execute(
        worker,
        layout,
        force_committed,
        [&staged[0], &staged[1], &inputs[2]],
    )?;
    if result.outputs != [inputs[0], inputs[1], inputs[2], inputs[1]] {
        return Err(
            io::Error::other("sparse readback or pinned allocation differs from expected").into(),
        );
    }
    // Both completion fences and all readbacks have been checked. The host may
    // retire its old mapping, then publish the verified bytes at the new offset.
    runtime.unmap_buffer_page(a, offsets[0])?;
    runtime.map_buffer_page(a, offsets[2], a_page, Access::ReadWrite)?;
    runtime.write_buffer(Side::Cpu, a, offsets[2], &result.outputs[2])?;
    runtime.read_buffer(Side::Cpu, a, offsets[2], &mut staged[0])?;
    runtime.read_buffer(Side::Cpu, b, offsets[1], &mut staged[1])?;
    if staged != [inputs[2], inputs[1]] {
        return Err(vuma_core::Error::VerificationFailed.into());
    }
    println!(
        "Hardware sparse workload | adapter={} | debug_layer={} | mode={:?} | fences={:?}",
        result.adapter,
        if result.debug_layer {
            "enabled"
        } else {
            "unavailable"
        },
        result.mode,
        result.fences
    );
    println!("PASS | live_allocations=2 | virtual_bytes={} | allocated_bytes={} | mapping_calls={} | bytes_verified={}",
        8 * PAGE, result.allocated_bytes, result.mapping_calls, 4 * LEN);
    Ok(())
}

pub fn run_sparse_session(
    worker: &Path,
    force_committed: bool,
    json: bool,
) -> Result<(), Box<dyn Error>> {
    use vuma_d3d12::sparse::{execute_session, TileAccess};
    const LEN: usize = workload::PAYLOAD_BYTES;
    let inputs: [[u8; LEN]; 5] =
        [13, 31, 47, 53, 71].map(|seed| std::array::from_fn(|i| ((i * seed + seed) % 251) as u8));
    let access = |resource, tile, upload| TileAccess {
        resource,
        tile,
        upload,
    };
    let stages = [
        [
            access(0, 1, Some(&inputs[0])),
            access(1, 2, Some(&inputs[1])),
        ],
        [access(2, 0, Some(&inputs[2])), access(1, 2, None)],
        [access(2, 0, None), access(0, 3, Some(&inputs[3]))],
        [access(1, 0, Some(&inputs[4])), access(0, 3, None)],
    ];
    let report = execute_session(worker, &stages, force_committed)?;
    if json {
        use std::io::Write;
        use vuma_d3d12::sparse::Mode;
        let mode = match report.mode {
            Mode::Reserved => "reserved",
            Mode::Committed => "committed",
        };
        let mut out = io::stdout().lock();
        write!(
            out,
            r#"{{"schema":1,"mode":"hardware-sparse","correct":true,"debug_layer":{},"allocation":"{mode}","virtual_bytes":{},"allocated_bytes":{},"mapping_calls":{},"bytes_verified":{},"stages":["#,
            report.debug_layer,
            12 * PAGE_SIZE,
            report.allocated_bytes,
            report.mapping_calls,
            report.verified_bytes
        )?;
        for (index, ([first, second], receipt)) in stages.iter().zip(&report.stages).enumerate() {
            if index != 0 {
                write!(out, ",")?;
            }
            write!(
                out,
                r#"{{"fence":{},"mapping_calls":{},"uploads":{},"first_resource":{},"first_tile":{},"second_resource":{},"second_tile":{}}}"#,
                receipt.fence,
                receipt.mapping_calls,
                usize::from(first.upload.is_some()) + usize::from(second.upload.is_some()),
                first.resource,
                first.tile,
                second.resource,
                second.tile
            )?;
        }
        writeln!(out, "]}}")?;
        return Ok(());
    }
    println!(
        "Hardware sparse session | adapter={} | debug_layer={} | mode={:?} | fence={}",
        report.adapter,
        if report.debug_layer {
            "enabled"
        } else {
            "unavailable"
        },
        report.mode,
        report.completed_fence
    );
    println!(
        "PASS | live_allocations=3 | allocated_bytes={} | mapping_calls={} | bytes_verified={}",
        report.allocated_bytes, report.mapping_calls, report.verified_bytes
    );
    Ok(())
}
pub fn run_residency(worker: &Path, cap: u64) -> Result<(), Box<dyn Error>> {
    use vuma_d3d12::residency::{self, Placement};
    let budget = residency::budget(worker)?;
    let placement = residency::choose(budget.local, cap);
    let initial: [u8; workload::PAYLOAD_BYTES] =
        workload::initial().try_into().expect("fixed workload size");
    let report = residency::exercise(worker, placement, &initial)?;
    let labels: &[&str] = if placement == Placement::Resident {
        &["before", "active", "evicted", "restored"]
    } else {
        &["before", "active"]
    };
    println!(
        "Hardware residency | debug_layer={} | placement={placement:?} | policy_cap_bytes={cap}",
        if report.debug_layer {
            "enabled"
        } else {
            "unavailable"
        }
    );
    for (stage, sample) in labels.iter().zip(report.snapshots) {
        println!(
            "{stage} | local_budget={} local_usage={} non_local_budget={} non_local_usage={}",
            sample.local.bytes, sample.local.usage, sample.non_local.bytes, sample.non_local.usage
        );
    }
    let count = u32::from(placement == Placement::Resident);
    println!(
        "PASS | bytes_verified={} | evict_calls={count} | make_resident_calls={count}",
        report.readback.len()
    );
    Ok(())
}

pub fn run_queues(worker: &Path, shader: &Path, json: bool) -> Result<(), Box<dyn Error>> {
    const LEN: usize = workload::PAYLOAD_BYTES;
    let inputs: [[u8; LEN]; 2] =
        [3, 11].map(|seed| std::array::from_fn(|i| ((i * seed + seed) % 251) as u8));
    let completed = vuma_d3d12::queues::Queue::default().try_submit(worker, shader, &inputs)?;
    for (input, output) in inputs.iter().zip(&completed.outputs) {
        if workload::run_with_input(Backend::Reference, input)?.output != *output {
            return Err(vuma_core::Error::VerificationFailed.into());
        }
    }
    if json {
        return queues_json(&completed).map_err(Into::into);
    }
    println!(
        "Hardware queues | debug_layer={} | copy_fence={} | compute_fence={}",
        if completed.debug_layer {
            "enabled"
        } else {
            "unavailable"
        },
        completed.copy_fence,
        completed.compute_fence
    );
    println!(
        "PASS | jobs={} | bytes_verified={}",
        completed.outputs.len(),
        completed.outputs.len() * LEN
    );
    if let Some(timings) = completed.timings {
        for (index, job) in timings.iter().enumerate() {
            for (name, stage) in [
                ("upload", job.upload),
                ("compute", job.compute),
                ("readback", job.readback),
            ] {
                println!(
                    "GPU timing | job={} | stage={name} | begin_ns={} | end_ns={}",
                    index + 1,
                    stage.begin_ns,
                    stage.end_ns
                );
            }
        }
        if let [first, second] = timings.as_slice() {
            println!(
                "GPU timing | estimated_upload_compute_overlap_ns={}",
                first.compute.overlap_ns(second.upload)
            );
        }
    } else {
        println!("GPU timing | unavailable on this adapter");
    }
    Ok(())
}

fn queues_json(completed: &vuma_d3d12::queues::Completed) -> io::Result<()> {
    use std::io::Write;
    let mut out = io::stdout().lock();
    write_queue_report(&mut out, completed)?;
    writeln!(out)
}

fn write_queue_report(
    mut out: impl io::Write,
    completed: &vuma_d3d12::queues::Completed,
) -> io::Result<()> {
    write!(
        out,
        r#"{{"schema":1,"mode":"hardware-queues","correct":true,"debug_layer":{},"copy_fence":{},"compute_fence":{},"jobs":{},"bytes_verified":{},"timings":"#,
        completed.debug_layer,
        completed.copy_fence,
        completed.compute_fence,
        completed.outputs.len(),
        completed.outputs.len() * workload::PAYLOAD_BYTES
    )?;
    if let Some(timings) = &completed.timings {
        write!(out, "[")?;
        for (index, job) in timings.iter().enumerate() {
            if index != 0 {
                write!(out, ",")?;
            }
            write!(out, "{{")?;
            for (separator, name, interval) in [
                ("", "upload", job.upload),
                (",", "compute", job.compute),
                (",", "readback", job.readback),
            ] {
                write!(
                    out,
                    r#"{separator}"{name}":{{"begin_ns":{},"end_ns":{}}}"#,
                    interval.begin_ns, interval.end_ns
                )?;
            }
            write!(out, "}}")?;
        }
        write!(out, "]")?;
    } else {
        write!(out, "null")?;
    }
    write!(out, "}}")
}

pub fn run_queue_wide(
    worker: &Path,
    shader: &Path,
    blocks: usize,
    common_start: bool,
) -> Result<(), Box<dyn Error>> {
    use vuma_d3d12::queues::{Queue, MAX_BLOCKS};
    const LEN: usize = workload::PAYLOAD_BYTES;
    if !(2..=MAX_BLOCKS).contains(&blocks) {
        return Err("wide queue jobs require 2 to 2048 blocks".into());
    }
    // A fixed seed with distinct blocks catches skipped or repeated dispatch groups.
    let mut state = 0x9835_19abu32;
    let input: Vec<u8> = (0..2 * blocks * LEN)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        })
        .collect();
    let queue = Queue::default();
    let result = if common_start {
        queue.try_submit_wide_prequeued(worker, shader, blocks, &input)?
    } else {
        queue.try_submit_wide(worker, shader, blocks, &input)?
    };
    for (source, output) in input
        .as_chunks::<LEN>()
        .0
        .iter()
        .zip(result.outputs.as_chunks::<LEN>().0)
    {
        if workload::run_with_input(Backend::Reference, source)?.output != *output {
            return Err(vuma_core::Error::VerificationFailed.into());
        }
    }
    println!(
        "PASS | jobs=2 | bytes_per_job={} | bytes_verified={} | debug_layer={}",
        blocks * LEN,
        result.outputs.len(),
        if result.debug_layer {
            "enabled"
        } else {
            "unavailable"
        }
    );
    if let Some(timings) = result.timings {
        let [first, second] = timings.as_slice() else {
            return Err(vuma_core::Error::VerificationFailed.into());
        };
        println!(
            "GPU timing | compute_begin_ns={} | compute_end_ns={} | upload_begin_ns={} | upload_end_ns={} | estimated_overlap_ns={}",
            first.compute.begin_ns,
            first.compute.end_ns,
            second.upload.begin_ns,
            second.upload.end_ns,
            first.compute.overlap_ns(second.upload)
        );
    } else {
        println!("GPU timing | unavailable on this adapter");
    }
    Ok(())
}
pub fn run_queue_session(
    worker: &Path,
    shader: &Path,
    batches: usize,
) -> Result<(), Box<dyn Error>> {
    use vuma_d3d12::queues::{MAX_BATCHES, MAX_JOBS};
    const LEN: usize = workload::PAYLOAD_BYTES;
    if !(2..=MAX_BATCHES).contains(&batches) {
        return Err("expected 2 to 32 GPU batches".into());
    }
    let inputs: Vec<[[u8; LEN]; MAX_JOBS]> = (0..batches)
        .map(|batch| {
            std::array::from_fn(|job| {
                let seed = 1 + MAX_JOBS * batch + job;
                std::array::from_fn(|i| ((i * seed + seed) % 251) as u8)
            })
        })
        .collect();
    let completed =
        vuma_d3d12::queues::Queue::default().try_submit_session(worker, shader, &inputs)?;
    for (input, output) in inputs.as_flattened().iter().zip(&completed.outputs) {
        if workload::run_with_input(Backend::Reference, input)?.output != *output {
            return Err(vuma_core::Error::VerificationFailed.into());
        }
    }
    println!("PASS | batches={batches} | reused_slots=2 | copy_fence={} | compute_fence={} | bytes_verified={} | debug_layer={}",
        completed.copy_fence, completed.compute_fence, completed.outputs.len() * LEN,
        if completed.debug_layer { "enabled" } else { "unavailable" });
    Ok(())
}

pub fn run_residency_session(
    worker: &Path,
    json: bool,
    watched: bool,
) -> Result<(), Box<dyn Error>> {
    use vuma_d3d12::residency::{self, BudgetWake};
    let report = if watched {
        residency::exercise_watched_session(worker)?
    } else {
        residency::exercise_session(worker)?
    };
    let notifications = report
        .wakeups
        .iter()
        .filter(|&&wake| wake == BudgetWake::Notification)
        .count();
    let timeouts = report.wakeups.len() - notifications;
    if json {
        use std::io::Write;
        use vuma_d3d12::residency::Placement;
        let mut out = io::stdout().lock();
        write!(
            out,
            r#"{{"schema":1,"mode":"hardware-residency","correct":true,"debug_layer":{},"fence":{},"evictions":{},"restorations":{},"bytes_verified":{},"notifications":{notifications},"wait_timeouts":{timeouts},"steps":["#,
            report.debug_layer,
            report.fence,
            report.evictions,
            report.restorations,
            report.bytes_verified
        )?;
        for (index, (snapshot, placement)) in report.steps.iter().enumerate() {
            if index != 0 {
                write!(out, ",")?;
            }
            let placement = match placement {
                Placement::Resident => "resident",
                Placement::Staged => "staged",
            };
            write!(
                out,
                r#"{{"placement":"{placement}","local_budget":{},"local_usage":{},"non_local_budget":{},"non_local_usage":{}}}"#,
                snapshot.local.bytes,
                snapshot.local.usage,
                snapshot.non_local.bytes,
                snapshot.non_local.usage
            )?;
        }
        writeln!(out, "]}}")?;
        return Ok(());
    }
    for (index, (snapshot, placement)) in report.steps.iter().enumerate() {
        println!("Step {} | placement={placement:?} | local_budget={} | local_usage={} | non_local_budget={} | non_local_usage={}",
            index + 1, snapshot.local.bytes, snapshot.local.usage, snapshot.non_local.bytes, snapshot.non_local.usage);
    }
    println!("PASS | steps={} | fence={} | evictions={} | restorations={} | bytes_verified={} | debug_layer={}",
        report.steps.len(), report.fence, report.evictions, report.restorations, report.bytes_verified,
        if report.debug_layer { "enabled" } else { "unavailable" });
    if watched {
        println!("DXGI budget wait | notifications={notifications} | timeouts={timeouts}");
    }
    Ok(())
}

pub fn run_queue_live(
    worker: &Path,
    shader: &Path,
    batches: usize,
    json: bool,
) -> Result<(), Box<dyn Error>> {
    use vuma_d3d12::queues::{Queue, MAX_BATCHES};
    const LEN: usize = workload::PAYLOAD_BYTES;
    if !(1..=MAX_BATCHES).contains(&batches) {
        return Err("expected 1 to 32 captures".into());
    }
    let queue = Queue::default();
    let mut session = if json {
        queue.try_open_timed(worker, shader)?
    } else {
        queue.try_open(worker, shader)?
    };
    let mut batch: [[u8; LEN]; 2] =
        [13, 23].map(|seed| std::array::from_fn(|i| ((i * seed + seed) % 251) as u8));
    let mut receipts = Vec::with_capacity(batches);
    for _ in 0..batches {
        let receipt = session.submit(&batch)?;
        for (input, output) in batch.iter().zip(&receipt.outputs) {
            if workload::run_with_input(Backend::Reference, input)?.output != *output {
                return Err(vuma_core::Error::VerificationFailed.into());
            }
        }
        // Supply the next batch only after checking the previous GPU results.
        batch.copy_from_slice(&receipt.outputs);
        receipts.push(receipt);
    }
    session.finish()?;
    if json {
        use std::io::Write;
        let mut out = io::stdout().lock();
        write!(
            out,
            r#"{{"schema":1,"mode":"hardware-queue-session","correct":true,"captures":["#
        )?;
        for (index, receipt) in receipts.iter().enumerate() {
            if index != 0 {
                write!(out, ",")?;
            }
            write_queue_report(&mut out, receipt)?;
        }
        writeln!(out, "]}}")?;
        return Ok(());
    }
    let receipt = receipts.last().expect("at least one batch completed");
    println!("PASS | independent_batches={batches} | copy_fence={} | compute_fence={} | bytes_verified={} | debug_layer={}",
        receipt.copy_fence, receipt.compute_fence, 2 * batches * LEN,
        if receipt.debug_layer { "enabled" } else { "unavailable" });
    Ok(())
}

pub fn run_texture(worker: &Path) -> Result<(), Box<dyn Error>> {
    use vuma_core::texture::{Rect, Rgba8Layout};
    let pitch = 160;
    let layout = Rgba8Layout::new(37, 19, pitch)?;
    let rect = Rect {
        x: 7,
        y: 3,
        width: 23,
        height: 11,
    };
    let initial: Vec<_> = (0..layout.packed_len())
        .map(|i| ((i * 13 + 19) % 253) as u8)
        .collect();
    let replacement: Vec<_> = initial.iter().map(|byte| !byte).collect();
    let mut guest = vec![0x5a; layout.byte_len()];
    layout.write_packed(&mut guest, &initial)?;
    let mut runtime = Runtime::new(Backend::Lazy);
    let id = runtime.create_buffer(guest.len() as u64)?;
    let page = runtime.create_page()?;
    runtime.map_buffer_page(id, 0, page, Access::ReadWrite)?;
    runtime.write_buffer(Side::Cpu, id, 0, &guest)?;

    let receipt = runtime.transform_buffer(id, 0, guest.len(), |staging| {
        let packed = layout.pack(staging).map_err(io::Error::other)?;
        let result = vuma_d3d12::texture::execute(worker, layout, rect, &packed, &replacement)?;
        layout
            .write_packed(staging, &result.patched)
            .map_err(io::Error::other)?;
        Ok::<_, io::Error>(result)
    })?;
    runtime.read_buffer(Side::Cpu, id, 0, &mut guest)?;
    if layout.pack(&guest)? != receipt.patched
        || guest
            .chunks_exact(pitch)
            .any(|row| row[layout.row_bytes()..].iter().any(|&byte| byte != 0x5a))
    {
        return Err(vuma_core::Error::VerificationFailed.into());
    }
    println!("PASS | guest_pitch={pitch} | native_pitch={} | bytes_verified={} | padding=preserved | debug_layer={}",
        receipt.row_pitch, receipt.verified_bytes,
        if receipt.debug_layer { "enabled" } else { "unavailable" });
    Ok(())
}

pub fn run_texture_bc1(worker: &Path) -> Result<(), Box<dyn Error>> {
    use vuma_core::texture::{Bc1Layout, Rect};

    let pitch = 64;
    let layout = Bc1Layout::new(20, 12, pitch)?;
    let rect = Rect {
        x: 4,
        y: 4,
        width: 8,
        height: 8,
    };
    let initial: Vec<_> = (0..layout.packed_len())
        .map(|i| ((i * 13 + 19) % 253) as u8)
        .collect();
    let replacement: Vec<_> = initial.iter().map(|byte| !byte).collect();
    let mut guest = vec![0x5a; pitch * 3];
    layout.write_packed(&mut guest, &initial)?;
    let input = layout.pack(&guest)?;
    let report = vuma_d3d12::texture::execute_bc1(worker, layout, rect, &input, &replacement)?;
    layout.write_packed(&mut guest, &report.patched)?;
    if layout.pack(&guest)? != report.patched
        || guest
            .chunks_exact(pitch)
            .any(|row| row[layout.row_bytes()..].iter().any(|&byte| byte != 0x5a))
    {
        return Err(vuma_core::Error::VerificationFailed.into());
    }
    println!("PASS | format=BC1 | guest_pitch={pitch} | native_pitch={} | bytes_verified={} | padding=preserved | debug_layer={}",
        report.row_pitch, report.verified_bytes,
        if report.debug_layer { "enabled" } else { "unavailable" });
    Ok(())
}

pub fn run_texture_bc1_mips(worker: &Path) -> Result<(), Box<dyn Error>> {
    use vuma_core::texture::Bc1Layout;

    let layouts = Bc1Layout::mips(20, 12, 5, 16)?;
    let selected = 4;
    let input: Vec<_> = (0..layouts.iter().map(|m| m.packed_len()).sum::<usize>())
        .map(|i| ((i * 13 + 19) % 253) as u8)
        .collect();
    let replacement = vec![0xaa; layouts[selected].packed_len()];
    let report =
        vuma_d3d12::texture::execute_bc1_mips(worker, &layouts, selected, &input, &replacement)?;
    let mut offset = 0;
    for (layout, native) in layouts.iter().zip(&report.footprints) {
        let mut guest = vec![0x5a; layout.byte_len()];
        let packed = &report.packed[offset..offset + layout.packed_len()];
        layout.write_packed(&mut guest, packed)?;
        if layout.pack(&guest)? != packed
            || guest
                .chunks_exact(layout.row_pitch())
                .any(|row| row[layout.row_bytes()..].iter().any(|&byte| byte != 0x5a))
        {
            return Err(vuma_core::Error::VerificationFailed.into());
        }
        println!(
            "BC1 mip | size={}x{} | block_rows={} | native_pitch={} | copy_offset={}",
            layout.width(),
            layout.height(),
            layout.block_rows(),
            native.row_pitch,
            native.offset
        );
        offset += layout.packed_len();
    }
    println!("PASS | format=BC1 | mips={} | replaced_mip={selected} | bytes_verified={} | padding=preserved | debug_layer={}",
        layouts.len(), report.verified_bytes,
        if report.debug_layer { "enabled" } else { "unavailable" });
    Ok(())
}

pub fn run_texture_mips(worker: &Path) -> Result<(), Box<dyn Error>> {
    use vuma_core::texture::Rgba8Layout;
    let layouts = Rgba8Layout::mips(37, 19, 4, 16)?;
    let selected = 2;
    let mut input = Vec::new();
    let mut guest = Vec::with_capacity(layouts.len());
    for (level, layout) in layouts.iter().enumerate() {
        let packed: Vec<_> = (0..layout.packed_len())
            .map(|i| ((i * (level + 13) + 71 * level) % 253) as u8)
            .collect();
        let mut bytes = vec![0x5a; layout.byte_len()];
        layout.write_packed(&mut bytes, &packed)?;
        input.extend(layout.pack(&bytes)?);
        guest.push(bytes);
    }
    let replacement = vec![0xaa; layouts[selected].packed_len()];
    let report =
        vuma_d3d12::texture::execute_mips(worker, &layouts, selected, &input, &replacement)?;
    let mut cursor = 0;
    for (level, ((layout, bytes), footprint)) in layouts
        .iter()
        .zip(&mut guest)
        .zip(&report.footprints)
        .enumerate()
    {
        let packed = &report.packed[cursor..cursor + layout.packed_len()];
        layout.write_packed(bytes, packed)?;
        if layout.pack(bytes)? != packed
            || bytes
                .chunks_exact(layout.row_pitch())
                .any(|row| row[layout.row_bytes()..].iter().any(|&byte| byte != 0x5a))
        {
            return Err(vuma_core::Error::VerificationFailed.into());
        }
        cursor += layout.packed_len();
        println!(
            "Mip {level} | size={}x{} | guest_pitch={} | native_pitch={} | copy_offset={}",
            layout.width(),
            layout.height(),
            layout.row_pitch(),
            footprint.row_pitch,
            footprint.offset
        );
    }
    println!("PASS | mips={} | replaced_mip={selected} | bytes_verified={} | padding=preserved | debug_layer={}",
        layouts.len(), report.verified_bytes, if report.debug_layer { "enabled" } else { "unavailable" });
    Ok(())
}

pub fn run_adaptive(worker: &Path, pinned: u64, cap: u64) -> Result<(), Box<dyn Error>> {
    let result = vuma_d3d12::residency::exercise_admission_with_cap(worker, pinned, cap)?;
    let budget = result.budget;
    println!("DXGI admission | local_budget={} | local_usage={} | non_local_budget={} | non_local_usage={} | policy_cap_bytes={cap}",
        budget.local.bytes, budget.local.usage, budget.non_local.bytes, budget.non_local.usage);
    let mode = if let Some(victim) = result.victim {
        format!("victim={victim}")
    } else {
        format!("placement={:?}", result.placement)
    };
    println!(
        "PASS | pinned={pinned} {mode} | fences=3 | bytes_verified=24576 | debug_layer={}",
        if result.debug_layer {
            "enabled"
        } else {
            "unavailable"
        }
    );
    Ok(())
}

pub fn run_dirty_copy(worker: &Path, failure: Option<&Path>) -> Result<(), Box<dyn Error>> {
    use vuma_core::{DirtyTracking, ExternalError};
    const LEN: usize = workload::PAYLOAD_BYTES;
    let initial: [u8; LEN] = std::array::from_fn(|i| (i % 251) as u8);
    for (name, policy) in [
        ("exact", DirtyTracking::ExactRanges),
        ("interval", DirtyTracking::Interval),
    ] {
        let (mut runtime, id, page) = seed_dirty_copy(policy, &initial)?;
        runtime.write_buffer(Side::Cpu, id, 0, &[17; 64])?;
        runtime.write_buffer(Side::Cpu, id, (LEN - 64) as u64, &[83; 64])?;
        let sync = |runtime: &mut Runtime, worker: &Path| {
            runtime.sync_external(page, Side::Gpu, |runs, backing| {
                let fresh = backing[..LEN].try_into().expect("fixed dirty-copy size");
                vuma_d3d12::patch::execute(worker, &initial, fresh, runs)
            })
        };
        let epoch = runtime.page_epochs(page)?;
        let before = runtime.transfers();
        if let Some(bad_worker) = failure.filter(|_| policy == DirtyTracking::ExactRanges) {
            let result = sync(&mut runtime, bad_worker);
            if !matches!(result, Err(ExternalError::Backend(error)) if error.to_string().contains("without signaling its patch fence"))
                || runtime.page_epochs(page)? != epoch
                || runtime.transfers() != before
            {
                return Err(vuma_core::Error::VerificationFailed.into());
            }
            println!("Unsignaled patch fence preserved the destination epoch and counters");
        }

        let report = sync(&mut runtime, worker)?.ok_or(vuma_core::Error::VerificationFailed)?;
        let completed_epoch = runtime.page_epochs(page)?;
        let transfers = runtime.transfers();
        if completed_epoch.gpu != epoch.cpu
            || completed_epoch.cpu != epoch.cpu
            || transfers.upload_bytes - before.upload_bytes != report.patch_bytes as u64
            || transfers.uploads - before.uploads != report.runs as u64
        {
            return Err(vuma_core::Error::VerificationFailed.into());
        }
        println!("PASS | tracking={name} | patch_bytes={} | runs={} | verified_bytes={LEN} | fence=2 | debug_layer={}",
            report.patch_bytes, report.runs, if report.debug_layer { "enabled" } else { "unavailable" });
    }
    Ok(())
}

fn seed_dirty_copy(
    policy: vuma_core::DirtyTracking,
    initial: &[u8; workload::PAYLOAD_BYTES],
) -> Result<(Runtime, vuma_core::BufferId, vuma_core::PhysicalPageId), vuma_core::Error> {
    let mut runtime = Runtime::with_dirty_tracking(Backend::Lazy, policy);
    let id = runtime.create_buffer(initial.len() as u64)?;
    let page = runtime.create_page()?;
    runtime.map_buffer_page(id, 0, page, Access::ReadWrite)?;
    runtime.write_buffer(Side::Cpu, id, 0, initial)?;
    runtime.read_buffer(Side::Gpu, id, 0, &mut [0])?;
    Ok((runtime, id, page))
}

fn sync_patch(
    runtime: &mut Runtime,
    page: vuma_core::PhysicalPageId,
    session: &mut vuma_d3d12::patch::Session<'_>,
) -> io::Result<vuma_d3d12::patch::Completed> {
    runtime
        .sync_external(page, Side::Gpu, |runs, backing| {
            let fresh = backing[..workload::PAYLOAD_BYTES]
                .try_into()
                .expect("fixed dirty-copy size");
            session.patch(fresh, runs)
        })
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::other("expected pending dirty runs"))
}

pub fn run_dirty_session(worker: &Path, failure: Option<&Path>) -> Result<(), Box<dyn Error>> {
    use vuma_core::DirtyTracking;
    const LEN: usize = workload::PAYLOAD_BYTES;
    let initial: [u8; LEN] = std::array::from_fn(|i| (i % 251) as u8);
    let (mut runtime, buffer, page) = seed_dirty_copy(DirtyTracking::ExactRanges, &initial)?;
    let alias = runtime.create_buffer(LEN as u64)?;
    runtime.map_buffer_page(alias, 0, page, Access::ReadWrite)?;
    let uploads = runtime.transfers().upload_bytes;
    let operations = [
        (buffer, 0, &[17; 64][..]),
        (alias, (LEN - 64) as u64, &[83; 64][..]),
        (buffer, 256, &[29; 32][..]),
    ];
    let debug_layer = vuma_d3d12::patch::run_session(worker, &initial, |session| {
        let mut debug_layer = true;
        for (index, (id, offset, data)) in operations.iter().enumerate() {
            runtime
                .write_buffer(Side::Cpu, *id, *offset, data)
                .map_err(io::Error::other)?;
            let receipt = sync_patch(&mut runtime, page, session)?;
            if receipt.fence != index + 2 {
                return Err(io::Error::other("dirty session completed a stale fence"));
            }
            debug_layer &= receipt.debug_layer;
        }
        Ok(debug_layer)
    })?;
    let count = operations.len();
    let bytes = runtime.transfers().upload_bytes - uploads;
    let epochs = runtime.page_epochs(page)?;
    if epochs.cpu != epochs.gpu || bytes != 160 {
        return Err(vuma_core::Error::VerificationFailed.into());
    }
    println!("PASS | patches={count} | initial_uploads=1 | patch_bytes={bytes} | verified_bytes={} | fence={} | debug_layer={}",
        count * LEN, count + 1, if debug_layer { "enabled" } else { "unavailable" });

    if let Some(bad_worker) = failure {
        let (mut runtime, id, page) = seed_dirty_copy(DirtyTracking::ExactRanges, &initial)?;
        let mut previous = initial;
        let mut pending = None;
        let failed = vuma_d3d12::patch::run_session(bad_worker, &initial, |session| {
            runtime
                .write_buffer(Side::Cpu, id, 0, &[3; 64])
                .map_err(io::Error::other)?;
            sync_patch(&mut runtime, page, session)?;
            runtime
                .read_buffer(Side::Cpu, id, 0, &mut previous)
                .map_err(io::Error::other)?;
            runtime
                .write_buffer(Side::Cpu, id, 128, &[47; 32])
                .map_err(io::Error::other)?;
            pending = Some((
                runtime.page_epochs(page).map_err(io::Error::other)?,
                runtime.transfers(),
            ));
            sync_patch(&mut runtime, page, session)
        });
        if !matches!(failed, Err(error) if error.to_string().contains("without signaling its patch fence"))
            || pending != Some((runtime.page_epochs(page)?, runtime.transfers()))
        {
            return Err(vuma_core::Error::VerificationFailed.into());
        }
        let retry = vuma_d3d12::patch::run_session(worker, &previous, |session| {
            sync_patch(&mut runtime, page, session)
        })?;
        let epoch = runtime.page_epochs(page)?;
        if retry.fence != 2 || retry.patch_bytes != 32 || epoch.cpu != epoch.gpu {
            return Err(vuma_core::Error::VerificationFailed.into());
        }
        println!(
            "Dirty session recovered from an unsignaled second patch using the last verified bytes"
        );
    }
    Ok(())
}

pub fn run_sparse_live(worker: &Path, force_committed: bool) -> Result<(), Box<dyn Error>> {
    use vuma_d3d12::sparse::{run_live, TileAccess};
    const LEN: usize = workload::PAYLOAD_BYTES;
    let inputs: [[u8; LEN]; 5] =
        [19, 31, 47, 53, 71].map(|seed| std::array::from_fn(|i| ((i * seed + seed) % 251) as u8));
    let access = |resource, tile, upload| TileAccess {
        resource,
        tile,
        upload,
    };
    run_live(worker, force_committed, |pool| {
        let first = pool.submit(&[access(0, 1, Some(&inputs[0])), access(1, 2, Some(&inputs[1]))])?;
        let tile = first.outputs[0][0] % 4;
        let second = pool.submit(&[access(1, 2, None), access(2, tile, Some(&inputs[2]))])?;
        if second.slots != [1, 0] || second.outputs[0] != inputs[1] {
            return Err(io::Error::other("reordered read changed a retained slot"));
        }
        let third = pool.submit(&[access(2, tile, Some(&inputs[3])), access(1, 2, None)])?;
        if third.mapping_calls != 0 {
            return Err(io::Error::other("a retained tile was remapped during an overwrite"));
        }
        let next_tile = third.outputs[0][0] % 4;
        let fourth = pool.submit(&[access(0, next_tile, Some(&inputs[4])), access(2, tile, None)])?;
        if fourth.slots != [1, 0] || fourth.outputs[1] != inputs[3] {
            return Err(io::Error::other("reordered write changed a retained slot"));
        }
        let maps = first.mapping_calls + second.mapping_calls + third.mapping_calls + fourth.mapping_calls;
        let info = pool.info();
        Ok((info.mode, info.debug_layer, info.allocated_bytes, fourth.fence, maps))
    }).map(|(mode, debug, allocated, fence, maps)| {
        println!("PASS | live_stages={fence} | mode={mode:?} | allocated_bytes={allocated} | mapping_calls={maps} | bytes_verified={} | debug_layer={}",
            2 * LEN * fence, if debug { "enabled" } else { "unavailable" });
    })?;
    Ok(())
}

pub fn run_sparse_pool(worker: &Path, force_committed: bool) -> Result<(), Box<dyn Error>> {
    use vuma_d3d12::sparse::{run_pool, PoolConfig, TileAccess};
    const LEN: usize = workload::PAYLOAD_BYTES;
    let config = PoolConfig {
        resources: 4,
        slots: 6,
    };
    let bytes: [[u8; LEN]; 9] = [3, 5, 11, 13, 19, 23, 31, 41, 47]
        .map(|seed| std::array::from_fn(|i| ((i * seed + seed) % 251) as u8));
    let access = |resource, tile, upload| TileAccess {
        resource,
        tile,
        upload,
    };
    let (mode, debug, allocated, total_maps) = run_pool(worker, force_committed, config, |pool| {
        let start = [(0, 0), (0, 1), (1, 0), (1, 1), (2, 0), (3, 0)];
        let first = pool.submit_many(&std::array::from_fn::<_, 6, _>(|i| {
            access(start[i].0, start[i].1, Some(&bytes[i]))
        }))?;

        let locations = [
            access(3, 0, None),
            access(0, 1, None),
            access(3, 1, Some(&bytes[6])),
            access(2, 0, None),
            access(0, 0, None),
            access(1, 2, Some(&bytes[7])),
        ];
        let second = pool.submit_many(&locations)?;
        if second.slots != [5, 1, 2, 4, 0, 3] {
            return Err(io::Error::other(
                "a generalized sparse pool disturbed a retained physical slot",
            ));
        }

        let mut rewrite = locations.map(|entry| access(entry.resource, entry.tile, None));
        rewrite[4].upload = Some(&bytes[8]);
        let third = pool.submit_many(&rewrite)?;
        if third.fence != 3
            || third.mapping_calls != 0
            || third.outputs[1] != bytes[1]
            || third.outputs[4] != bytes[8]
        {
            return Err(io::Error::other(
                "updating one tile modified its neighbor or mapping",
            ));
        }
        let info = pool.info();
        Ok((
            info.mode,
            info.debug_layer,
            info.allocated_bytes,
            first.mapping_calls + second.mapping_calls + third.mapping_calls,
        ))
    })?;
    println!("PASS | resources={} | slots={} | mode={mode:?} | allocated_bytes={allocated} | mapping_calls={total_maps} | bytes_verified={} | debug_layer={}",
        config.resources, config.slots, 3 * usize::from(config.slots) * LEN,
        if debug { "enabled" } else { "unavailable" });
    Ok(())
}

pub fn run_residency_mixed(worker: &Path, force_staged: bool) -> Result<(), Box<dyn Error>> {
    let report = vuma_d3d12::residency::exercise_mixed(worker, force_staged)?;
    println!("PASS | pinned=texture | newcomer={:?} | buffer_allocation={} | texture_allocation={} | bytes_verified={} | fences=3 | debug_layer={}",
        report.placement, report.buffer_bytes, report.texture_bytes, report.bytes_verified,
        if report.debug_layer { "enabled" } else { "unavailable" });
    Ok(())
}
