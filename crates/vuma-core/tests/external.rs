// SPDX-License-Identifier: MPL-2.0

use std::io;
use vuma_core::{Access, Backend, Runtime, Side, PAGE_SIZE};

#[test]
fn failed_external_work_leaves_both_epochs_and_alias_contents_untouched() {
    let mut runtime = Runtime::new(Backend::Lazy);
    let page = runtime.create_page().unwrap();
    let a = runtime.reserve(8, PAGE_SIZE as u64).unwrap();
    let alias = runtime.reserve(8, PAGE_SIZE as u64).unwrap();
    runtime.map(a, 0, page, Access::ReadWrite).unwrap();
    runtime.map(alias, 0, page, Access::ReadWrite).unwrap();
    runtime.write(Side::Gpu, a, 1, &[10, 11, 12]).unwrap();
    let epochs = runtime.page_epochs(page).unwrap();
    let counters = runtime.transfers();

    let failure = runtime.transform_external(alias, 1, 3, |staging| {
        assert_eq!(staging, &[10, 11, 12]);
        staging.fill(99);
        Err::<(), _>(io::Error::from(io::ErrorKind::TimedOut))
    });

    assert!(failure.is_err());
    assert_eq!(runtime.page_epochs(page).unwrap(), epochs);
    assert_eq!(runtime.transfers(), counters);
    let mut actual = [0; 5];
    runtime.read(Side::Gpu, a, 0, &mut actual).unwrap();
    assert_eq!(actual, [0, 10, 11, 12, 0]);
}

#[test]
fn completed_external_work_commits_a_new_cpu_epoch_and_preserves_neighbors() {
    let mut runtime = Runtime::new(Backend::Lazy);
    let page = runtime.create_page().unwrap();
    let a = runtime.reserve(8, PAGE_SIZE as u64).unwrap();
    runtime.map(a, 0, page, Access::ReadWrite).unwrap();
    runtime.write(Side::Gpu, a, 0, &[1, 2, 3, 4]).unwrap();

    let receipt = runtime
        .transform_external(a, 1, 2, |staging| {
            assert_eq!(staging, &[2, 3]);
            staging.copy_from_slice(&[42, 43]);
            Ok::<_, io::Error>(7)
        })
        .unwrap();

    assert_eq!(receipt, 7);
    let epochs = runtime.page_epochs(page).unwrap();
    assert_eq!((epochs.cpu, epochs.gpu), (2, 1));
    let mut actual = [0; 5];
    runtime.read(Side::Cpu, a, 0, &mut actual).unwrap();
    assert_eq!(actual, [1, 42, 43, 4, 0]);
}

#[test]
fn external_work_rejects_read_only_and_cross_page_ranges_before_calling_backend() {
    let mut runtime = Runtime::new(Backend::Lazy);
    let size = PAGE_SIZE as u64;
    let a = runtime.reserve(2 * size, size).unwrap();
    let first = runtime.create_page().unwrap();
    let second = runtime.create_page().unwrap();
    runtime.map(a, 0, first, Access::ReadOnly).unwrap();
    runtime.map(a, size, second, Access::ReadWrite).unwrap();
    assert!(runtime
        .transform_external(a, 0, 1, |_| -> io::Result<()> { panic!("read-only") })
        .is_err());
    runtime.unmap(a, 0).unwrap();
    runtime.map(a, 0, first, Access::ReadWrite).unwrap();
    assert!(runtime
        .transform_external(a, size - 1, 2, |_| -> io::Result<()> {
            panic!("cross-page")
        })
        .is_err());
}
