// SPDX-License-Identifier: MPL-2.0

use std::{error::Error, io, path::Path};
use vuma_core::{workload, Access, Backend, Runtime, Side, PAGE_SIZE};

pub fn run(worker: &Path, shader: &Path) -> Result<(), Box<dyn Error>> {
    let len = workload::PAYLOAD_BYTES;
    let [(_, reference), _, (_, simulated)] = workload::compare()?;

    let mut runtime = Runtime::new(Backend::Lazy);
    let allocation = runtime.reserve(len as u64, PAGE_SIZE as u64)?;
    let page = runtime.create_page()?;
    runtime.map(allocation, 0, page, Access::ReadWrite)?;
    runtime.write(Side::Cpu, allocation, 0, &workload::initial())?;
    let before = runtime.page_epochs(page)?;
    let completion = runtime.transform_external(allocation, 0, len, |staging| {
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
    runtime.read(Side::Cpu, allocation, 0, &mut output)?;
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
