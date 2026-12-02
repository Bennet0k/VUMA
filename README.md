# VUMA

**Virtual Unified Memory Architecture** · Windows x64 · v0.0.1-alpha

*Unify the address space, not the hardware.*

When the CPU and a discrete GPU each keep a copy of the same buffer, a write can make one copy stale. VUMA is an experimental Rust runtime for that problem. It tracks which copy has the latest data and tries to move only what the next access needs.

## What works today

You can reserve a range of guest addresses, map it in 64 KiB pages, and read or write the same page through different addresses. The CPU model lets you compare three ways of handling writes. **Reference** keeps one copy, **Eager** synchronizes after each write, and **Lazy** waits until an access needs the latest bytes. The desktop Monitor shows the transfer counts from that comparison.

In the 4 KiB synthetic workload, all three models returned identical bytes. Lazy needed one readback instead of two and copied 3,072 bytes back instead of 4,096. On the CPU, Lazy still took slightly longer than Eager in that run. [Benchmark results and raw data](docs/BENCHMARKING.md)

A separate D3D12 test ran two compute dispatches on a GTX 1660 and checked all 4,096 output bytes with the debug layer enabled. The next step is to connect real D3D12 transfers and fence completion to the Rust runtime. [Roadmap](docs/ROADMAP.md) · [Hardware test results](docs/research/HARDWARE_COMPATIBILITY.md)

## Try it on Windows

From the repository root in PowerShell, run the synthetic workload or open the Monitor.

```powershell
cargo run -p vuma-cli -- workload
.\scripts\run-monitor.ps1
```

The Monitor uses Windows PowerShell 5.1 and Windows Forms. VUMA's command-line tools build with Rust and the x64 MSVC toolchain. [Development setup](docs/DEVELOPMENT_SETUP.md)

| To | Run |
| --- | --- |
| Build the workspace | `.\scripts\build.ps1` |
| Run the checks and tests | `.\scripts\test.ps1` |
| Check the CLI and runtime | `cargo run -p vuma-cli -- doctor` |
| Print runtime information | `cargo run -p vuma-cli -- info` |
| Run the synthetic benchmark | `.\scripts\benchmark.ps1` |
| Compare dirty-tracking policies | `.\scripts\benchmark.ps1 -Dirty` |
| Check that the Monitor can load and refresh | `.\scripts\run-monitor.ps1 -SmokeTest` |

For the hardware test, use an x64 MSVC toolchain, a Windows SDK with D3D12 Options16 headers, DXC on PATH, and a D3D12 adapter with Shader Model 6.0 support. Install Windows Graphics Tools to run it with the debug layer.

```powershell
.\scripts\test-gpu.ps1
```

[Memory model](docs/MEMORY_MODEL.md) · [Development status](docs/DEVELOPMENT_STATUS.md) · [Known limitations](docs/KNOWN_LIMITATIONS.md)

## License

VUMA is available under the [Mozilla Public License 2.0](LICENSE). See the [contribution and licensing policy](docs/CONTRIBUTING_AND_LICENSE_POLICY.md).
