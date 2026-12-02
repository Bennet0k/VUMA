# VUMA

Virtual Unified Memory Architecture · v0.0.1-alpha · Experimental

**Unify the address space, not the hardware.**

VUMA explores how a Windows runtime can preserve selected shared-memory semantics on PCs with discrete GPUs. The first prototype models CPU and GPU buffer access using sparse logical pages, explicit reads and writes, and three coherency policies. A separate Direct3D 12 probe validates the same final byte pattern on hardware.

## Development progress

**Phase 2 complete: lazy coherency.** The synchronous CPU model tracks copy epochs per physical page and supports interval and 4 KiB bitmap dirty tracking. The Reference, Eager, and Lazy models produced the same 4096-byte output in the synthetic buffer workload. Compared with Eager, Lazy reduced simulated readbacks from two to one and readback bytes from 4096 to 3072. [Roadmap](docs/ROADMAP.md) · [Benchmark results](docs/BENCHMARKING.md)

The standalone D3D12 probe ran on a GTX 1660 and verified all 4096 output bytes after two compute dispatches. A local development run also passed with the D3D12 debug layer enabled. Connecting real GPU transfers and fence completion to the Rust runtime is part of Phase 3.

## Run on Windows

Use the [development setup](docs/DEVELOPMENT_SETUP.md) for the required tools, main entry points, and repository layout.

From the repository root in PowerShell, with Rust and Cargo available:

```powershell
.\scripts\build.ps1
.\scripts\test.ps1
cargo run -p vuma-cli -- doctor
cargo run -p vuma-cli -- info
cargo run -p vuma-cli -- workload
.\scripts\benchmark.ps1
.\scripts\run-monitor.ps1
```

The desktop Monitor uses Windows PowerShell 5.1 and Windows Forms. It invokes the Rust CLI and renders the measured transfer counters from the CPU simulation. Run its smoke test with `.\scripts\run-monitor.ps1 -SmokeTest`.

The hardware probe requires an x64 MSVC toolchain, Windows SDK headers with D3D12 Options16, DXC on PATH, and a hardware D3D12 adapter that supports Shader Model 6.0.

```powershell
.\scripts\test-gpu.ps1
```

## Current scope

| Component | Available behavior |
| --- | --- |
| Address space | 64 KiB logical pages, checked reservations, mappings, aliases, and stale handle checks |
| CPU model | Reference, eager shadow, and lazy coherency policies with partial writes |
| Telemetry | Upload/readback operations and bytes, and allocated backing bytes |
| Monitor | Synthetic workload dashboard with refresh, comparison chart, and counters |
| GPU | Standalone D3D12 compute probe on one hardware configuration |

See the [memory model](docs/MEMORY_MODEL.md), [known limitations](docs/KNOWN_LIMITATIONS.md), and [development status](docs/DEVELOPMENT_STATUS.md).

## License

VUMA is licensed under the [Mozilla Public License 2.0](LICENSE). See the [development and licensing policy](docs/CONTRIBUTING_AND_LICENSE_POLICY.md).
