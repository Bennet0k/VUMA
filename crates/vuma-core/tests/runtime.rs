use vuma_core::{workload, Access, Backend, Error, Runtime, Side, Transfers, PAGE_SIZE};

const PAGE: u64 = PAGE_SIZE as u64;

#[test]
fn workload_matches_and_eliminates_intermediate_readback() {
    let [(_, reference), (_, eager), (_, lazy)] = workload::compare().unwrap();
    assert_eq!(reference.transfers, Transfers::default());
    assert_eq!(
        eager.transfers,
        Transfers {
            uploads: 1,
            readbacks: 2,
            upload_bytes: 4096,
            readback_bytes: 4096
        }
    );
    assert_eq!(
        lazy.transfers,
        Transfers {
            uploads: 1,
            readbacks: 1,
            upload_bytes: 4096,
            readback_bytes: 3072
        }
    );
    assert_eq!(lazy.output, workload::expected());
}

#[test]
fn aliases_share_data_and_permissions_are_per_mapping() {
    let mut runtime = Runtime::new(Backend::Lazy);
    let a = runtime.reserve(PAGE, PAGE).unwrap();
    let b = runtime.reserve(PAGE, PAGE).unwrap();
    let page = runtime.create_page().unwrap();
    runtime.map(a, 0, page, Access::ReadWrite).unwrap();
    runtime.map(b, 0, page, Access::ReadOnly).unwrap();
    let address = vuma_core::GuestAddress(b.base().0 + 2);
    assert_eq!(runtime.translate(b, address).unwrap().page, page);
    assert_eq!(runtime.committed_bytes(), 0);
    runtime.read(Side::Cpu, b, 0, &mut [1]).unwrap();
    assert_eq!(runtime.committed_bytes(), 0);
    runtime.write(Side::Gpu, a, 2, &[1, 2]).unwrap();
    let mut data = [0; 4];
    runtime.read(Side::Cpu, b, 0, &mut data).unwrap();
    assert_eq!(data, [0, 0, 1, 2]);
    assert_eq!(runtime.write(Side::Cpu, b, 0, &[7]), Err(Error::ReadOnly));
    assert_eq!(runtime.destroy_page(page), Err(Error::PageInUse));
    runtime.release(a).unwrap();
    assert_eq!(
        runtime.read(Side::Gpu, a, 0, &mut data),
        Err(Error::UnknownAllocation)
    );
    runtime.unmap(b, 0).unwrap();
    runtime.destroy_page(page).unwrap();
    assert_eq!(
        runtime.map(b, 0, page, Access::ReadWrite),
        Err(Error::UnknownPage)
    );
    assert_eq!(runtime.committed_bytes(), 0);
}

#[test]
fn validates_entire_access_before_mutation() {
    let mut runtime = Runtime::new(Backend::Lazy);
    let a = runtime.reserve(PAGE + 1, PAGE).unwrap();
    let first = runtime.create_page().unwrap();
    runtime.map(a, 0, first, Access::ReadWrite).unwrap();
    assert_eq!(
        runtime.write(Side::Gpu, a, PAGE - 1, &[1, 2]),
        Err(Error::Unmapped)
    );
    assert_eq!(runtime.committed_bytes(), 0);
    let mut data = [8; 2];
    assert_eq!(
        runtime.read(Side::Gpu, a, PAGE - 1, &mut data),
        Err(Error::Unmapped)
    );
    assert_eq!(data, [8; 2]);
    let second = runtime.create_page().unwrap();
    assert_eq!(
        runtime.map(a, 0, second, Access::ReadWrite),
        Err(Error::AlreadyMapped)
    );
    runtime.map(a, PAGE, second, Access::ReadWrite).unwrap();
    assert_eq!(
        runtime.write(Side::Gpu, a, PAGE - 1, &[1, 2, 3]),
        Err(Error::OutOfBounds)
    );
    runtime.write(Side::Gpu, a, PAGE - 1, &[1, 2]).unwrap();
    runtime.read(Side::Cpu, a, PAGE - 1, &mut data).unwrap();
    assert_eq!(data, [1, 2]);
}

#[test]
fn overwriting_the_full_dirty_interval_skips_copy() {
    let mut runtime = Runtime::new(Backend::Lazy);
    let a = runtime.reserve(PAGE, PAGE).unwrap();
    let page = runtime.create_page().unwrap();
    runtime.map(a, 0, page, Access::ReadWrite).unwrap();
    runtime.write(Side::Gpu, a, 4, &[4, 5]).unwrap();
    runtime.write(Side::Cpu, a, 3, &[1, 2, 3]).unwrap();
    assert_eq!(runtime.transfers(), Transfers::default());
    let mut data = [0; 5];
    runtime.read(Side::Gpu, a, 2, &mut data).unwrap();
    assert_eq!(data, [0, 1, 2, 3, 0]);
    assert_eq!(runtime.transfers().upload_bytes, 3);
}

#[test]
fn fixed_seed_mixed_operations_match_reference_across_pages_and_aliases() {
    let mut runtimes = [Backend::Reference, Backend::Eager, Backend::Lazy].map(Runtime::new);
    let allocations = runtimes.each_mut().map(|runtime| {
        let a = runtime.reserve(2 * PAGE, PAGE).unwrap();
        let alias = runtime.reserve(PAGE, PAGE).unwrap();
        let first = runtime.create_page().unwrap();
        let second = runtime.create_page().unwrap();
        runtime.map(a, 0, first, Access::ReadWrite).unwrap();
        runtime.map(a, PAGE, second, Access::ReadWrite).unwrap();
        runtime.map(alias, 0, second, Access::ReadWrite).unwrap();
        [a, alias]
    });
    let mut seed = 0x7d09_d2a3_9ba4_b115_u64;
    for _ in 0..500 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let alias = (seed & 1) as usize;
        let side = if seed & 2 == 0 { Side::Cpu } else { Side::Gpu };
        let len = 1 + ((seed >> 3) & 63) as usize;
        let offset = if alias == 0 {
            PAGE - 64 + ((seed >> 10) & 127)
        } else {
            (seed >> 10) & 127
        };
        let payload = vec![(seed >> 20) as u8; len];
        if seed & 4 == 0 {
            for (runtime, allocation) in runtimes.iter_mut().zip(allocations) {
                runtime
                    .write(side, allocation[alias], offset, &payload)
                    .unwrap();
            }
        } else {
            let outputs = runtimes
                .each_mut()
                .into_iter()
                .zip(allocations)
                .map(|(runtime, allocation)| {
                    let mut out = vec![0; len];
                    runtime
                        .read(side, allocation[alias], offset, &mut out)
                        .unwrap();
                    out
                })
                .collect::<Vec<_>>();
            assert_eq!(outputs[0], outputs[1]);
            assert_eq!(outputs[0], outputs[2]);
        }
    }
    let final_outputs = runtimes
        .each_mut()
        .into_iter()
        .zip(allocations)
        .map(|(runtime, allocation)| {
            let mut out = vec![0; 2 * PAGE_SIZE];
            runtime.read(Side::Cpu, allocation[0], 0, &mut out).unwrap();
            out
        })
        .collect::<Vec<_>>();
    assert_eq!(final_outputs[0], final_outputs[1]);
    assert_eq!(final_outputs[0], final_outputs[2]);
}

#[test]
fn runtime_rejects_foreign_handles_even_at_the_same_virtual_address() {
    let mut a = Runtime::new(Backend::Lazy);
    let mut b = Runtime::new(Backend::Lazy);
    let foreign = a.reserve(PAGE, PAGE).unwrap();
    let local = b.reserve(PAGE, PAGE).unwrap();
    assert_eq!(foreign.base(), local.base());
    let foreign_page = a.create_page().unwrap();
    let local_page = b.create_page().unwrap();
    assert_eq!(
        b.map(local, 0, foreign_page, Access::ReadWrite),
        Err(Error::UnknownPage)
    );
    assert_eq!(
        b.map(foreign, 0, local_page, Access::ReadWrite),
        Err(Error::UnknownAllocation)
    );
}
