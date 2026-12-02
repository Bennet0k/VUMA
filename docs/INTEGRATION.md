# Integration

The Windows x64 proof of concept exposes a versioned C ABI for one caller-owned 4,096-byte buffer. The public header declares the entry points, status codes, and pointer contract. [C header](../crates/vuma-adapter/include/vuma_adapter.h)

The caller checks the ABI version, then selects the CPU reference path or the D3D12 path. D3D12 mode takes explicit UTF-8 paths to the worker and shader. The debug-required mode also checks that the debug layer was enabled. The adapter waits for the worker and checks the GPU result against the CPU reference before modifying the caller's bytes. On error, the caller can retry with the reference mode using the original input.

```powershell
.\scripts\test-gpu-adapter.ps1 -RequireDebugLayer
```

The standalone native client dynamically loads the Rust DLL. The test checks an invalid length, recovery from a missing worker and an unsignaled GPU fence, and successful hardware output.

The ABI is synchronous and supports one fixed workload. Caller-owned D3D12 resources and integration with external runtimes remain open. [Adapter RFC](RFC/0008-compatibility-adapters.md)


## Rust queue sessions

Use `vuma_d3d12::queues::SessionPool` to hold one native worker for an executable and shader pair. Each lease accepts two 4,096-byte buffers per request and returns once both fences complete. A second checkout receives backpressure until the current lease is dropped. Fence values are scoped to the pool-local worker generation returned by the lease. The next checkout after batch 32 opens a fresh generation. Call `shutdown` when the pool is idle to close the worker and check its exit status.

```powershell
.\scripts\test-gpu-queues.ps1 -RequireDebugLayer -Stress
```
