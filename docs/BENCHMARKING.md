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
