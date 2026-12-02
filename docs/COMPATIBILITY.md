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

The local ZIP contains the x64 CLI, adapter DLL, compute and queue workers, DXIL shader, C header, license, and a manifest of SHA-256 hashes and imported DLLs. Its executables and DLL use a static C runtime. The shader runs through the Windows D3D12 driver. [Rust linkage reference](https://doc.rust-lang.org/reference/linkage.html#static-and-dynamic-c-runtimes)

## Open coverage

Additional physical GPU vendors, external runtime resource ownership, additional texture formats and layouts, and public API stability remain open. [Known limitations](KNOWN_LIMITATIONS.md) · [Roadmap](ROADMAP.md)
