# Development status · 2026-12-02

| Component | Status | Evidence |
| --- | --- | --- |
| Cargo workspace | COMPILED | Rust x64 debug and benchmark release builds |
| Address manager, physical pages, mapped access | TESTED | Unit and integration suites |
| Reference, eager, and lazy models | TESTED | Reference equality, fixed-seed mixed operations, exact transfer counters |
| CLI and telemetry | TESTED | doctor, info, workload, JSON Monitor consumer |
| CPU benchmark | TESTED | 600 measured samples, each checked against reference |
| Windows Forms Monitor | TESTED | Two workload refreshes, table and chart checks, visual PNG inspection |
| Standalone D3D12 compute probe | HARDWARE_VALIDATED | GTX 1660, 4096 validated output bytes |
| D3D12 runtime attachment | DESIGNED | [Runtime RFC](RFC/0001-vuma-architecture.md) |
| Texture translation, adaptive placement, queue scheduler | DESIGNED | [Roadmap](ROADMAP.md) and RFCs |
| Compatibility adapters | NOT_STARTED | Platform and lifetime research open |

## Verification

- Documented the verified Windows toolchain, main CLI entry point, and repository layout in [Development setup](DEVELOPMENT_SETUP.md).

- `scripts/build.ps1` built the Cargo workspace.
- `scripts/test.ps1` checked formatting, Cargo check, seven Rust tests, Clippy with warnings denied, and Rustdoc.
- `scripts/run-monitor.ps1 -SmokeTest -Screenshot target/monitor.png` verified chart data, table values, and repeat refresh.
- `scripts/benchmark.ps1 -Raw` produced 200 observations per backend after 20 warm-ups per backend.
- `scripts/test-gpu.ps1` built HLSL with DXC and the probe with MSVC, then validated GPU results.

During development, Clippy flagged alignment syntax and a deprecated atomic method. Both were corrected. The Monitor smoke test initially hit an ambiguous Windows Forms font constructor. Explicit argument types fixed the failure. The captured dashboard was inspected after forcing visible layout for screenshot capture.

## Boundaries and next checkpoint

D3D12 debug-layer messages, reserved resources, additional hardware vendors, and live adapters remain unvalidated. Wire one committed D3D12 buffer and its completion token into the Rust runtime as the next execution milestone. See the [benchmark report](BENCHMARKING.md) and [known limitations](KNOWN_LIMITATIONS.md).
