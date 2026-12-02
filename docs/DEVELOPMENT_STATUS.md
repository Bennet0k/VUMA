# Development status · 2026-12-02

Phase 3 is complete for the synchronous committed-buffer workload. The Rust CLI uses an isolated D3D12 worker and checks the GPU output before the runtime advances its host epoch. The dedicated resource registry from Phase 1 remains open.

The owner selected [MPL-2.0](../LICENSE). The license is recorded in source notices and Cargo metadata.

| Component | Status | Evidence |
| --- | --- | --- |
| Cargo workspace | COMPILED | Rust x64 debug and benchmark release builds |
| Address manager, physical pages, mapped access | TESTED | Unit and integration suites |
| Reference, eager, and lazy models | TESTED | Reference equality, fixed-seed mixed operations, exact transfer counters |
| CLI and telemetry | TESTED | doctor, info, workload, JSON Monitor consumer |
| CPU benchmark | TESTED | 600 measured samples, each checked against reference |
| Copy epochs and dirty tracking | TESTED | Two added integration tests, fixed-seed comparisons, 360 runtime samples and 120 isolated metadata samples |
| Windows Forms Monitor | TESTED | Two workload refreshes, table and chart checks, visual PNG inspection |
| Standalone D3D12 compute probe | HARDWARE_VALIDATED | GTX 1660, 4096 validated output bytes |
| D3D12 runtime attachment | HARDWARE_VALIDATED | GTX 1660, debug layer enabled, fence 1, 4,096 correct bytes, host epoch 1 → 2 |
| Unconfirmed D3D12 completion | TESTED | Hardware test worker submitted with an unsignaled fence and exited with no completion frame. Rust separately tested that failed backend work preserves page data and epochs. |
| Texture translation, adaptive placement, queue scheduler | DESIGNED | [Roadmap](ROADMAP.md) and RFCs |
| Compatibility adapters | NOT_STARTED | Platform and lifetime research open |

## Verification

- Documented the verified Windows toolchain, main CLI entry point, and repository layout in [Development setup](DEVELOPMENT_SETUP.md).

- `scripts/build.ps1` built the Cargo workspace.
- `scripts/test.ps1` checked formatting, Cargo check, fourteen Rust tests, Clippy with warnings denied, and Rustdoc. The ignored profiling test was executed separately in release mode during Phase 2.
- `scripts/run-monitor.ps1 -SmokeTest -Screenshot target/monitor.png` verified chart data, table values, and repeat refresh.
- `scripts/benchmark.ps1 -Raw` produced 200 observations per backend after 20 warm-ups per backend.
- `scripts/test-gpu.ps1` built HLSL with DXC and the probe with MSVC, then validated GPU results. With Windows Graphics Tools installed, the first debug-layer run flagged the DEFAULT buffer's initial state. The probe now starts that buffer in COMMON, explicitly transitions it to COPY_DEST, and passes debug-layer validation.
- `scripts/test-gpu-runtime.ps1 -RequireDebugLayer` checked an intentionally unsignaled command-queue fence, then verified the successful Rust-driven workload with one 4,096-byte hardware upload and one 4,096-byte hardware readback.

During development, Clippy flagged alignment syntax and a deprecated atomic method. Both were corrected. The Monitor smoke test initially hit an ambiguous Windows Forms font constructor. Explicit argument types fixed the failure. The captured dashboard was inspected after forcing visible layout for screenshot capture.

## Boundaries and next checkpoint

Reserved resources, additional hardware vendors, and live adapters remain unvalidated. Next, exercise a reserved buffer with a partial tile mapping and prove safe tile reuse. See the [benchmark report](BENCHMARKING.md) and [known limitations](KNOWN_LIMITATIONS.md).
