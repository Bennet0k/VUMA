# Compatibility

The current workspace version is `0.0.1-alpha`. This page records the environments and workloads that have passed verification.

| Environment | Verified scope | Reproduction |
| --- | --- | --- |
| Windows 11 Pro x64, build 26200, NVIDIA GeForce GTX 1660, driver 32.0.16.2140 | D3D12 debug-layer compute and retry, sparse and committed controls, DXGI residency, queue sessions and stress, native C ABI, and RGBA8 and BC1 copies | `scripts/test-hardware-suite.ps1 -Passes 3 -RequireSparse` |
| Windows 11 Pro x64, Microsoft Basic Render Driver via WARP | Standalone software D3D12 compute, 4,096 checked bytes | `scripts/test-gpu.ps1 -Warp -RequireDebugLayer` |
| GitHub-hosted Windows Server 2025 and Ubuntu 24.04 x64 | Formatting, Rust workspace checks, unit and integration tests, Clippy, and Rustdoc | `scripts/test.ps1` |
| Windows 11 Pro x64, extracted local archive | Manifest verification, CPU CLI smoke test, two-dispatch D3D12 workload, and native client using the packaged DLL | `scripts/package-windows.ps1 -RequireDebugLayer` |

For machines with multiple GPUs, [use the DXGI adapter selector](DEVELOPMENT_SETUP.md#select-a-physical-adapter).

The GitHub workflow runs on pushes and pull requests targeting `main`. Physical GPU validation uses the isolated workers on the development machine. [First verified CPU workflow](https://github.com/Bennet0k/VUMA/actions/runs/46857020634)

## API entry points

- `vuma_core::Runtime` provides checked byte-buffer handles, explicit pages and mappings, and CPU coherency models.
- `vuma_d3d12::queues` provides bounded worker sessions, dual-fence receipts, and a one-worker lease pool. Two 4 KiB jobs fit in each interactive request.
- `vuma-adapter` exposes C ABI version 1 for a caller-owned 4 KiB buffer. Use the supplied header to check the ABI version, choose the CPU or D3D12 path, and handle status codes. The same header exposes queue handles for two-buffer requests. [Integration guide](INTEGRATION.md)

The local ZIP contains the x64 CLI, adapter DLL, compute, queue, residency, and shared-buffer workers, DXIL shader, C header, license, and a manifest of SHA-256 hashes and imported DLLs. Its executables and DLL use a static C runtime. The shader runs through the Windows D3D12 driver. [Rust linkage reference](https://doc.rust-lang.org/reference/linkage.html#static-and-dynamic-c-runtimes)

## Compatibility policy for the first stable release

The first stable contract will cover the Windows x64 C interface in [vuma_adapter.h](../crates/vuma-adapter/include/vuma_adapter.h). It includes the ABI version query, the synchronous transform, and the queue open, transform, and close calls. It covers the exported names, calling conventions, numeric status and mode values, receipt layout, and caller ownership rules described in that header.

- A client keeps ownership of its buffers and receipt storage. VUMA neither retains those pointers after a call nor publishes partial output on failure. The synchronous CPU reference remains available for a retry.
- Queue handles belong to the loaded DLL instance. Close them before unloading it. Fence values are comparable within one handle and worker generation. A busy result allows a retry using the same handle.
- Updates within a stable ABI version may add entry points and fix behavior within the documented contract. Changes to exported signatures, layout, numeric constants, or documented behavior require a new ABI version. The package version identifies the release and the ABI version identifies the binary contract.
- Pair the DLL, worker executables, and shader from one package. The private worker protocols can change with the package. Rust crate APIs, CLI output, and Monitor capture formats remain experimental.
- Until a stable release is declared, check the ABI version and resolve every symbol the client uses. Early ABI 1 packages precede the queue and residency exports. Resolve the optional residency entry point before calling it. Select the synchronous path if the queue functions are unavailable and the workload fits it.

The release checks must exercise the documented interface from an independent native client. Check the synchronous CPU and GPU paths, preservation of bytes on failure, queue receipts and stale handles, and the extracted package. The roadmap tracks the remaining platform and runtime evidence.

## Open coverage

Additional physical GPU vendors, external runtime resource ownership, and additional texture formats and layouts remain open. The stable contract takes effect with the first stable release. [Known limitations](KNOWN_LIMITATIONS.md) · [Roadmap](ROADMAP.md)
