// SPDX-License-Identifier: MPL-2.0

use vuma_core::{Access, Backend, Error, Runtime, Side, PAGE_SIZE};

#[test]
fn destroying_one_buffer_preserves_the_shared_tail_in_another_buffer() {
    let mut runtime = Runtime::new(Backend::Reference);
    let page_bytes = PAGE_SIZE as u64;
    let first = runtime.create_buffer(page_bytes + 8).unwrap();
    let second = runtime.create_buffer(8).unwrap();
    let shared = runtime.create_page().unwrap();
    runtime
        .map_buffer_page(first, page_bytes, shared, Access::ReadWrite)
        .unwrap();
    runtime
        .map_buffer_page(second, 0, shared, Access::ReadOnly)
        .unwrap();
    let written = [7, 11, 13];
    runtime
        .write_buffer(Side::Gpu, first, page_bytes + 2, &written)
        .unwrap();
    runtime.destroy_buffer(first).unwrap();
    assert_eq!(runtime.destroy_page(shared), Err(Error::PageInUse));
    let mut observed = [0; 3];
    runtime
        .read_buffer(Side::Cpu, second, 2, &mut observed)
        .unwrap();
    assert_eq!(observed, written);
    assert_eq!(
        runtime.write_buffer(Side::Cpu, second, 2, &[1]),
        Err(Error::ReadOnly)
    );
    runtime.destroy_buffer(second).unwrap();
    runtime.destroy_page(shared).unwrap();
}

#[test]
fn recycled_resource_slot_never_revives_old_handle() {
    let mut runtime = Runtime::new(Backend::Lazy);
    let stale = runtime.create_buffer(32).unwrap();
    let page = runtime.create_page().unwrap();
    runtime
        .map_buffer_page(stale, 0, page, Access::ReadWrite)
        .unwrap();
    assert_eq!(runtime.destroy_page(page), Err(Error::PageInUse));
    runtime.destroy_buffer(stale).unwrap();
    runtime.destroy_page(page).unwrap();

    let live = runtime.create_buffer(32).unwrap();
    let mut byte = [0];
    assert_eq!(
        runtime.read_buffer(Side::Cpu, stale, 0, &mut byte),
        Err(Error::UnknownResource)
    );
    assert_ne!(stale, live);
    let other_page = runtime.create_page().unwrap();
    runtime
        .map_buffer_page(live, 0, other_page, Access::ReadWrite)
        .unwrap();
    runtime.write_buffer(Side::Gpu, live, 2, &[7]).unwrap();
    runtime.read_buffer(Side::Cpu, live, 2, &mut byte).unwrap();
    assert_eq!(byte, [7]);
}

#[test]
fn resource_handle_cannot_access_another_runtime_or_exceed_its_tail() {
    let page_bytes = PAGE_SIZE as u64;
    let mut owner = Runtime::new(Backend::Reference);
    let mut other = Runtime::new(Backend::Reference);
    let foreign = owner.create_buffer(1).unwrap();
    let own = other.create_buffer(page_bytes + 1).unwrap();
    let page = other.create_page().unwrap();
    assert_eq!(
        other.map_buffer_page(foreign, 0, page, Access::ReadWrite),
        Err(Error::UnknownResource)
    );
    other
        .map_buffer_page(own, page_bytes, page, Access::ReadWrite)
        .unwrap();
    assert_eq!(
        other.write_buffer(Side::Cpu, own, page_bytes, &[1, 2]),
        Err(Error::OutOfBounds)
    );
    other
        .write_buffer(Side::Cpu, own, page_bytes, &[3])
        .unwrap();
    other.unmap_buffer_page(own, page_bytes).unwrap();
    other.destroy_page(page).unwrap();
}
