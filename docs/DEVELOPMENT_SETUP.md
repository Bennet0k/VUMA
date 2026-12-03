# Development setup

Open the repository root in **Visual Studio Code** with **rust-analyzer**. Use
PowerShell at the repository root for builds and tests. The editor recommendation
is included in the repository. [Rust in VS Code](https://code.visualstudio.com/docs/languages/rust)

## Toolchain

| Scope | Software | Verified development machine |
| --- | --- | --- |
| Core, CLI, benchmark | Rust via rustup, Cargo, rustfmt, Clippy, x86-64 MSVC target | Rust 1.100.1 and the required components are installed |
| Windows linking and native probe | MSVC x64 Build Tools and Windows SDK | Visual Studio Build Tools 2026 18.10.3, SDK 10.0.26100.0 |
| Repository | Git | Installed |
| Desktop Monitor | Windows PowerShell 5.1 and Windows Forms | Available, Monitor smoke test passed |
| Hardware probe | DXC on PATH and a D3D12 hardware adapter with Shader Model 6.0 | DXC 1.9.0.5512 from an existing Vulkan SDK installation, GTX 1660 |
| GPU diagnostics | Windows Graphics Tools for the D3D12 debug layer, PIX for captures and profiling | Windows Graphics Tools installed and the probe passed with the debug layer enabled |

Visual Studio Build Tools provide the native compiler and linker. The full
Visual Studio IDE and Vulkan SDK are optional. A standalone DXC or the
Windows SDK's DXC can serve the D3D12 build when available on PATH.
[Windows MSVC Rust target](https://doc.rust-lang.org/rustc/platform-support/windows-msvc.html),
[DirectX tools and compiler](https://learn.microsoft.com/en-us/windows/desktop/directx-sdk--august-2009-),
[D3D12 debug setup](https://learn.microsoft.com/en-us/windows/win32/direct3d12/directx-12-programming-environment-set-up),
[PIX overview](https://learn.microsoft.com/en-us/windows/win32/direct3dtools/pix/articles/general/pix-overview)

## Entry points

- **Main executable** — `apps/vuma-cli/src/main.rs`. Use `doctor` to validate basic operation and `workload` to run the synthetic comparison.
- **Runtime API** — `crates/vuma-core/src/lib.rs`. The library owns virtual addresses, page mappings, and coherency policies.
- **Desktop UI** — `apps/vuma-monitor-desktop/Monitor.ps1`. Its data source is the CLI's `workload --json` output.
- **Hardware probe** — `tests/gpu/buffer_probe.cpp` with `shaders/buffer_write.hlsl`. It validates Direct3D 12 separately from the Rust runtime.

```powershell
.\scripts\build.ps1
.\scripts\test.ps1
cargo run -p vuma-cli -- doctor
.\scripts\run-monitor.ps1
.\scripts\benchmark.ps1
.\scripts\test-gpu.ps1
```

## Repository layout

```text
VUMA/
├── Cargo.toml                  Rust workspace root
├── Cargo.lock                  Locked Rust dependencies
├── .vscode/                    Editor recommendations
├── crates/
│   ├── vuma-core/              Runtime, addresses, coherency, CPU reference
│   ├── vuma-d3d12/             Rust orchestration and native D3D12 workers
│   └── vuma-adapter/           Windows C ABI and public header
├── apps/
│   ├── vuma-cli/               Main executable and telemetry JSON
│   ├── vuma-benchmark/         Benchmark runner
│   └── vuma-monitor-desktop/   Windows Forms UI
├── tests/gpu/                  Standalone native hardware tests
├── shaders/                    HLSL sources
├── scripts/                    Build, validation, and launch commands
├── docs/                       Architecture, decisions, research, benchmark data
└── target/                     Local build output and captures
```

Keep platform-independent behavior in `vuma-core` and D3D12 workers in `vuma-d3d12`. The standalone compute probe lives in `tests/gpu`. The C ABI and its header live in `vuma-adapter`.

## Continuous integration

The Rust workflow runs the workspace checks on Windows and Linux for pushes and pull requests targeting `main`. Physical D3D12 validation uses `scripts/test-hardware-suite.ps1` on a machine with a supported adapter and the debug layer.

## D3D12 software control

```powershell
.\scripts\test-gpu.ps1 -Warp -RequireDebugLayer
```

This runs the standalone compute probe on the Windows WARP software adapter. The probe checks the same 4,096 output bytes as the physical adapter run and labels the adapter in its output. [Microsoft WARP adapter API](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_4/nf-dxgi1_4-idxgifactory4-enumwarpadapter)


## Select a physical adapter

```powershell
.\scripts\test-gpu.ps1 -ListAdapters
.\scripts\test-hardware-suite.ps1 -Passes 3 -RequireSparse -AdapterIndex 0
```

Choose the ordinal from the DXGI list. The suite passes it to its child processes and records the selection in the local report. An unavailable ordinal fails the requested hardware test. Individual native workers also read the process-local `VUMA_D3D12_ADAPTER_INDEX` setting. [D3D12 device creation](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-d3d12createdevice)

## Cross-vendor hardware run

On each Windows test machine, start from the same commit with the existing Windows toolchain and D3D12 debug layer. Use `test-gpu.ps1 -ListAdapters` to find the index of the physical GPU to test. Index 0 below is an example, not a default for AMD or Intel.

```powershell
.\scripts\test-gpu.ps1 -ListAdapters
.\scripts\test-hardware-suite.ps1 -AdapterIndex 0 -ExpectedVendor AMD -Passes 3 -RequireSparse
```

Use `-ExpectedVendor Intel` for Intel and `-ExpectedVendor NVIDIA` for the NVIDIA control. The suite stops before running any workloads if the explicit DXGI index is absent, belongs to another vendor, or lacks D3D12 support. If sparse support is unavailable, you can rerun without `-RequireSparse` to test the committed fallback. Record that result as fallback coverage, not as a sparse pass.

Keep `report.json`, `timings.csv`, and the individual logs from the same run in `target/hardware-suite`. The report records the selected DXGI name and PCI IDs, plus the Windows driver inventory; match the PCI IDs before attributing a driver version. If identical cards have different driver entries, note the ambiguity. The CSV measures each entire check, including startup and build work where applicable. It is not GPU execution time. For shader migration, see the shared-check log for the persistent client's byte comparisons, fence progress, and confirmed evictions.

`tests/scripts/hardware-suite-contract.ps1` checks the runner against synthetic tools on Linux or Windows. This checks adapter selection, reporting, and failure handling, not D3D12 hardware.
