# Synthetic buffer benchmark

Measured on 2026-12-02 with Windows 11 Pro x64 build 26200, Intel Core i5-9400F, 16 GiB installed RAM, and NVIDIA GTX 1660 driver 32.0.16.2140. The benchmark workload runs on the CPU. Rust 1.100.1, Cargo release profile, 20 warm-ups and 200 measured iterations per backend in separate sequential batches. Timing includes runtime allocation, simulated operations, validation of intermediate reads, and cleanup. The final reference comparison is outside the measurement.

| Backend | Uploads | Readbacks | Upload bytes | Readback bytes | Median ns | P95 ns | P99 ns |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Reference | 0 | 0 | 0 | 0 | 20,400 | 27,200 | 52,100 |
| Eager | 1 | 2 | 4,096 | 4,096 | 44,600 | 62,000 | 70,200 |
| Lazy | 1 | 1 | 4,096 | 3,072 | 46,500 | 74,400 | 99,500 |

All output bytes matched. Relative to Eager, Lazy cut readback count by 50%, readback bytes by 25%, and total modeled transfer bytes by 12.5%. Lazy took longer in this run. Timing covers CPU simulation and does not establish GPU or PCIe performance.

The Git repository had no commit at measurement time. The [source hash manifest](benchmarks/sources.sha256) identifies the measured Rust sources and manifests. The [raw CSV](benchmarks/simulated-buffer.csv) contains all 600 samples. Percentiles use nearest rank.

```powershell
.\scripts\benchmark.ps1 -Iterations 200
.\scripts\benchmark.ps1 -Iterations 200 -Raw
```

A separate [hardware probe](research/HARDWARE_COMPATIBILITY.md) validated the equivalent final buffer pattern with two real compute dispatches. The hardware probe reads the full buffer once and reports no GPU performance timing.

## Dirty tracking comparison

Measured in release mode on the same host class and Rust 1.100.1. Each batch did two 64-byte CPU writes per page across 128 pre-backed pages, then a 1-byte simulated GPU read per page to trigger synchronization. The nearby writes start at offsets 0 and 128. The disjoint writes touch opposite ends of each page. The alias case issues the second write through another mapping of the same physical page. A full GPU-side read through the alias verifies every page after timing. Each combination ran 10 warm-up batches and 60 measured batches.

| Writes | Tracker | Write median / P95 (ns/page) | Sync median / P95 (ns/page) | Uploads/batch | Bytes/batch |
| --- | --- | ---: | ---: | ---: | ---: |
| Nearby | Interval | 333 / 368 | 210 / 252 | 128 | 24,576 |
| Nearby | Bitmap 4 KiB | 339 / 364 | 609 / 786 | 128 | 524,288 |
| Disjoint | Interval | 326 / 352 | 6,292 / 7,941 | 128 | 8,388,608 |
| Disjoint | Bitmap 4 KiB | 322 / 345 | 1,071 / 1,541 | 256 | 1,048,576 |
| Disjoint through alias | Interval | 327 / 410 | 6,352 / 9,120 | 128 | 8,388,608 |
| Disjoint through alias | Bitmap 4 KiB | 322 / 437 | 998 / 1,582 | 256 | 1,048,576 |

The bitmap copied 87.5% fewer bytes for disjoint writes and doubled the copy-run count. For the nearby writes it copied about 21 times as many bytes. Keep intervals as the default and opt in to bitmap mode for experiments with widely separated writes. Host CPU memcpy timing does not establish GPU queue or PCIe performance.

The separate metadata microbenchmark made 200,000 pairs of marks per sample, with optimizer barriers around inputs and outputs, one warm-up and 30 measured samples per combination. Median per mark was 1.29 ns for interval and 1.68–1.69 ns for bitmap. This diagnostic includes loop and optimizer-barrier effects. The timed runtime write path additionally includes lookups, validation, epochs and the 64-byte host write.

Reproduce the two measurements with the following commands. [Runtime CSV](benchmarks/dirty-tracking.csv) · [Metadata CSV](benchmarks/dirty-marks.csv)

```powershell
./scripts/benchmark.ps1 -Dirty -Iterations 60 -Raw
cargo test --locked --release -p vuma-core profile_dirty_marks -- --ignored --nocapture
```

## Cross-queue overlap

On the GTX 1660 with the debug layer enabled, ten independent two-job runs matched CPU Reference. The calibrated compute interval of job 1 and upload interval of job 2 had zero estimated intersection in all ten runs. Each job uses a 4,096-byte buffer and two short dispatches. Timing is bottom-of-pipe, normalized to the copy queue calibration, and may drift when idle. These samples do not establish throughput or overlap for larger workloads. [Raw timing pairs](benchmarks/queue-overlap.csv) · [D3D12 timing documentation](https://learn.microsoft.com/en-us/windows/win32/direct3d12/timing)


The wider experiment used five runs each at 64 KiB, 1 MiB, and 8 MiB per job. On the GTX 1660 with driver 32.0.16.2140 and debug validation, every run matched the CPU reference byte for byte. The measured interval intersection was zero in all 15 runs. The observations apply to this schedule and workload. [Raw wide timing pairs](benchmarks/queue-overlap-wide.csv)

```powershell
.\scripts\test-gpu-queues.ps1 -RequireDebugLayer -OverlapReport target/queue-wide.csv
```


## Queue session reuse

The release CLI interleaved 20 fresh-worker samples and 20 reused-worker samples on the GTX 1660 with driver 32.0.16.2140 and the debug layer enabled. Each measured request sent two 4,096-byte buffers and confirmed both fences. Both paths were warmed once and each result was compared with CPU Reference after timing.

| Session path | Median host time | 90th percentile host time |
| --- | ---: | ---: |
| Fresh worker with startup and shutdown | 308.628 ms | 317.156 ms |
| Exclusive checkout from a warmed pool | 0.962 ms | 1.097 ms |

These measurements include host and process costs for the stated paths. The reused path leaves the process alive. Both paths perform the same GPU workload. [Raw host timings](benchmarks/queue-pool.csv)

```powershell
.\scripts\test-gpu-queues.ps1 -RequireDebugLayer -PoolReport target/queue-pool.csv
```


## Common start fence experiment

Both queues can wait on one CPU-signaled fence while the host enqueues uploads, compute, and readbacks. Releasing the start fence leaves the normal dependency fences in place. The experiment interleaved incremental submission and common-start submission on GTX 1660 with driver 32.0.16.2140 and the D3D12 debug layer. It checked ten runs per mode at 1 MiB and 8 MiB per job.

Each of the 40 runs matched CPU Reference. The estimated intersection of compute for job 1 and upload for job 2 was zero in every run. The data describes this schedule and adapter. [Raw timing pairs](benchmarks/queue-start-fence.csv)

```powershell
.\scripts\test-gpu-queues.ps1 -RequireDebugLayer -StartReport target/queue-start.csv
```


## Exact dirty ranges

The fixed-capacity tracker records up to eight merged runs and uses a bounding interval when a ninth disjoint run arrives. This CPU simulation repeated the original three dirty workloads on the same host, with 60 checked samples per workload and policy. The table shows medians for the disjoint writes through an alias.

| Tracker | CPU writes (ns/page) | Shadow sync (ns/page) | Copy runs per batch | Bytes per batch |
| --- | ---: | ---: | ---: | ---: |
| Interval | 359.4 | 7,140.6 | 128 | 8,388,608 |
| 4 KiB bitmap | 351.2 | 993.8 | 256 | 1,048,576 |
| Exact ranges | 419.5 | 214.5 | 256 | 16,384 |

In the nearby-write case, the exact tracker synchronized 16,384 bytes versus 24,576 for the interval. Its median sync time was 239.1 ns/page versus 216.0 ns/page. The metadata microbenchmark observed 28.58–28.69 ns per exact mark, including allocation and destruction of the disjoint-run list. Comparable medians were 2.45 ns for interval and 3.10 ns for the bitmap. [Runtime samples](benchmarks/dirty-exact-tracking.csv) · [Metadata samples](benchmarks/dirty-exact-marks.csv)
