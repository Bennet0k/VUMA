// SPDX-License-Identifier: MPL-2.0

use std::{env, io, path::PathBuf};
use vuma_core::{workload, Access, Backend, ExternalError, Runtime, Side, PAGE_SIZE};

fn artifact(variable: &str) -> PathBuf {
    env::var_os(variable)
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("run the hardware script for {variable}"))
}

#[test]
#[ignore = "requires two native D3D12 workers and a hardware adapter"]
fn hardware_timeout_preserves_page_before_successful_retry() {
    let bad_worker = artifact("VUMA_D3D12_TEST_TIMEOUT_WORKER");
    let worker = artifact("VUMA_D3D12_TEST_WORKER");
    let shader = artifact("VUMA_D3D12_TEST_SHADER");
    let mut runtime = Runtime::new(Backend::Lazy);
    let initial = workload::initial();
    let len = initial.len();
    let page = runtime.create_page().unwrap();
    let allocation = runtime.reserve(len as u64, PAGE_SIZE as u64).unwrap();
    runtime.map(allocation, 0, page, Access::ReadWrite).unwrap();
    runtime.write(Side::Cpu, allocation, 0, &initial).unwrap();
    let before = runtime.page_epochs(page).unwrap();
    let counters = runtime.transfers();

    let failure = runtime
        .transform_external(allocation, 0, len, |staging| {
            vuma_d3d12::execute(&bad_worker, &shader, staging)
        })
        .unwrap_err();
    let ExternalError::Backend(error) = failure else {
        panic!("expected a backend error, received {failure}");
    };
    assert!(error
        .to_string()
        .contains("D3D12 fence timed out; terminating isolated worker"));
    assert_eq!(runtime.page_epochs(page).unwrap(), before);
    assert_eq!(runtime.transfers(), counters);
    let mut output = vec![0; len];
    runtime.read(Side::Cpu, allocation, 0, &mut output).unwrap();
    assert_eq!(output, initial);

    let reference = workload::run(Backend::Reference).unwrap();
    let receipt = runtime
        .transform_external(allocation, 0, len, |staging| {
            let receipt = vuma_d3d12::execute(&worker, &shader, staging)?;
            if staging != reference.output {
                return Err(io::Error::other("unexpected hardware readback"));
            }
            Ok(receipt)
        })
        .unwrap();
    let after = runtime.page_epochs(page).unwrap();
    assert_eq!(after.cpu, before.cpu + 1);
    assert_eq!(after.gpu, before.gpu);
    assert_eq!(runtime.transfers(), counters);
    assert_eq!(
        (
            receipt.fence,
            receipt.uploads,
            receipt.readbacks,
            receipt.dispatches
        ),
        (1, 1, 1, 2)
    );
    runtime.read(Side::Cpu, allocation, 0, &mut output).unwrap();
    assert_eq!(output, reference.output);
}

#[test]
#[ignore = "requires normal and failure-injecting queue workers and a hardware adapter"]
fn interactive_queue_discards_a_failed_worker_and_reopens() {
    let bad_worker = artifact("VUMA_D3D12_TEST_QUEUE_FAILURE");
    let worker = artifact("VUMA_D3D12_TEST_QUEUE_WORKER");
    let shader = artifact("VUMA_D3D12_TEST_QUEUE_SHADER");
    let queue = vuma_d3d12::queues::Queue::default();
    let batch = [[37; workload::PAYLOAD_BYTES], [83; workload::PAYLOAD_BYTES]];
    let verify = |receipt: vuma_d3d12::queues::Completed| {
        assert_eq!((receipt.copy_fence, receipt.compute_fence), (4, 2));
        for (input, output) in batch.iter().zip(receipt.outputs) {
            assert_eq!(
                workload::run_with_input(Backend::Reference, input)
                    .unwrap()
                    .output,
                output
            );
        }
    };
    let mut session = queue.try_open(&bad_worker, &shader).unwrap();
    assert!(
        matches!(queue.try_open(&worker, &shader), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
    );
    verify(session.submit(&batch).unwrap());
    assert!(session.submit(&batch).is_err());
    assert_eq!(
        session.submit(&batch).unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
    drop(session);

    let mut replacement = queue.try_open(&worker, &shader).unwrap();
    verify(replacement.submit(&batch).unwrap());
    replacement.finish().unwrap();
}

#[test]
#[ignore = "requires a native queue worker and a hardware adapter"]
fn queue_pool_reuses_and_rotates_native_workers() {
    use vuma_d3d12::queues::{SessionPool, MAX_BATCHES};
    let worker = artifact("VUMA_D3D12_TEST_QUEUE_WORKER");
    let shader = artifact("VUMA_D3D12_TEST_QUEUE_SHADER");
    let pool = SessionPool::new(&worker, &shader).unwrap();
    let require_debug = env::var("VUMA_D3D12_TEST_QUEUE_DEBUG").as_deref() == Ok("1");
    for index in 0..=MAX_BATCHES {
        let mut lease = pool.try_lease().unwrap();
        let same_generation = index < MAX_BATCHES;
        assert_eq!(lease.generation(), if same_generation { 1 } else { 2 });
        assert!(
            matches!(pool.try_lease(), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
        );
        assert_eq!(
            pool.shutdown().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        let batch = [
            [index as u8; workload::PAYLOAD_BYTES],
            [255 - index as u8; workload::PAYLOAD_BYTES],
        ];
        let receipt = lease.submit(&batch).unwrap();
        assert!(!require_debug || receipt.debug_layer);
        let completed = if same_generation { index + 1 } else { 1 };
        assert_eq!(
            (receipt.copy_fence, receipt.compute_fence),
            (4 * completed, 2 * completed)
        );
        for (input, output) in batch.iter().zip(receipt.outputs) {
            assert_eq!(
                workload::run_with_input(Backend::Reference, input)
                    .unwrap()
                    .output,
                output
            );
        }
    }
    pool.shutdown().unwrap();
}
