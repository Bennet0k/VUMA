# VUMA

**Virtual Unified Memory Architecture** · Windows x64 · v0.0.1-alpha

*Unify the address space, not the hardware.*

VUMA is an early Rust project for Windows. It asks a practical question: if the CPU and GPU each have a copy of a buffer, how often do we actually need to copy data between them? VUMA tracks what changed and waits to copy it until the other side needs a current copy.

## What works today

The prototype runs both sides of the comparison on the CPU. **Reference** keeps one copy. **Eager** updates the other copy after every write. **Lazy** waits until the other side needs to catch up. The Monitor shows how many transfers each approach makes and how many bytes it copies.

The runtime maps guest addresses in 64 KiB pages. Two guest addresses can point to the same page and see the same data. The [memory model](docs/MEMORY_MODEL.md) covers the mapping and synchronization rules.

All three approaches returned the same 4,096 bytes in the synthetic buffer test. Lazy copied data back once and moved 3,072 bytes. Eager copied back twice and moved 4,096 bytes. Eager was slightly faster in that CPU run. [Benchmark results and raw data](docs/BENCHMARKING.md)

The Rust CLI can also run the workload on real hardware. On a GTX 1660 with the D3D12 debug layer enabled, it uploaded the buffer once, ran two compute dispatches, and read it back once. All 4,096 bytes matched the CPU reference. [Roadmap](docs/ROADMAP.md) · [Hardware test results](docs/research/HARDWARE_COMPATIBILITY.md)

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

The hardware tests require x64 MSVC, Windows SDK headers for D3D12 Options16, DXC on PATH, and a D3D12 adapter with Shader Model 6.0 support. With Windows Graphics Tools installed, use the following command to verify the Rust path with the debug layer required.

```powershell
.\scripts\test-gpu-runtime.ps1 -RequireDebugLayer
```

The script builds the D3D12 worker and shader, checks that a timed-out submission returns no result, and then compares a successful GPU readback with the CPU reference. You can also run the standalone probe.

```powershell
.\scripts\test-gpu.ps1
```

The standalone sparse probe compares a committed buffer with a reserved buffer that reuses one backing tile after a fence.

```powershell
.\scripts\test-gpu-sparse.ps1 -RequireDebugLayer -RequireSparse
```

The Rust-driven sparse test keeps two buffers alive in one tile heap and verifies both after remapping one of them.

```powershell
.\scripts\test-gpu-sparse-runtime.ps1 -RequireDebugLayer -RequireSparse
```

The same sparse test also rotates two physical slots among three live buffers over four stages and checks both the sparse and committed results. The live variant uses each readback to help choose the next stage and verifies that rewriting a retained tile needs no mapping call.

The residency test reports the current DXGI budget, evicts and restores a completed buffer, and checks a staged copy under an artificial local cap. A second run rechecks the budget at each step and validates two eviction and restoration cycles. The adaptive test chooses among direct placement, eviction, and staged fallback with two live buffers. A mixed-resource case verifies that a pinned texture survives each placement decision.

```powershell
.\scripts\test-gpu-residency.ps1 -RequireDebugLayer
.\scripts\test-gpu-adaptive.ps1 -RequireDebugLayer
```

The queue test sends independent buffers through copy and compute queues. Additional checks reuse the queue and buffer resources across fixed batches and separate host requests. Both checks compare readbacks with the CPU reference.

```powershell
.\scripts\test-gpu-queues.ps1 -RequireDebugLayer
```

Add `-ReportPath target/queues.json` to capture the hardware timeline. Open it with `.\scripts\run-monitor.ps1 -QueueReport target/queues.json`.

For wider overlap measurements at three buffer sizes, use `-OverlapReport target/queue-wide.csv`. The Monitor can replay [DXGI budget and placement captures](docs/MONITOR.md#dxgi-budget-and-residency-replay) and [sparse mapping captures](docs/MONITOR.md#sparse-tile-mapping-replay) and [multi-batch queue sessions](docs/MONITOR.md#queue-session-replay), or follow new local captures as a test runs and lets you revisit the 30 most recent reports it observed. [Capture feed instructions](docs/MONITOR.md#follow-a-local-capture-feed)

The native adapter test checks single-buffer and queued C ABI requests, including recovery after an interrupted worker. [Integration and test command](docs/INTEGRATION.md)

[Development status](docs/DEVELOPMENT_STATUS.md) · [Verified compatibility](docs/COMPATIBILITY.md) · [Known limitations](docs/KNOWN_LIMITATIONS.md)

For a native RGBA8 round trip, run `.\scripts\test-gpu-texture.ps1 -RequireDebugLayer`. The test updates a rectangle and then, in a separate case, replaces one level of a four-level mip chain. The same script checks a block-aligned BC1 patch and replacement of the 1 × 1 level in a five-level BC1 chain. Each check verifies surrounding data and preserves guest padding.

Run `.\scripts\test-gpu-dirty-copy.ps1 -RequireDebugLayer` to check two 64-byte hardware patches against a full bounding-interval copy and verify retry after a missing fence.

## Repeat the hardware checks

```powershell
.\scripts\test-hardware-suite.ps1 -Passes 3 -RequireSparse
```

The suite requires the D3D12 debug layer and writes individual logs and a JSON report under `target/hardware-suite`. Omit `-RequireSparse` to allow a verified committed fallback if the adapter lacks sparse resources. [Select a specific physical adapter](docs/DEVELOPMENT_SETUP.md#select-a-physical-adapter)

For a separate D3D12 software control, run `.\scripts\test-gpu.ps1 -Warp -RequireDebugLayer`.

## Build a local Windows archive

```powershell
.\scripts\package-windows.ps1 -RequireDebugLayer
```

The script packages the x64 CLI, adapter DLL and C header, compute and queue workers, shader, and license. It checks the executable imports, verifies extracted hashes against the manifest, and exercises both the CLI and the native client from binaries in the extracted archive.

## License

VUMA is available under the [Mozilla Public License 2.0](LICENSE). See the [contribution and licensing policy](docs/CONTRIBUTING_AND_LICENSE_POLICY.md).
