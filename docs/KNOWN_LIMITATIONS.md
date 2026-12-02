# Known limitations

- The Rust runtime covers explicit byte-buffer access and serialized calls. Its CPU backends simulate GPU operations. The isolated D3D12 worker implements a separate synchronous path for a fixed 4,096-byte compute workload.
- Released virtual ranges are split and coalesced with first-fit reuse. Search cost can grow with the number of free ranges, and alignment gaps created while extending the address space remain unused.
- Dirty tracking defaults to one bounding interval per logical page. An opt-in 4 KiB bitmap avoids clean gaps at the cost of copying full chunks and potentially using more transfers. Reads synchronize all dirty runs of each touched page.
- Buffer handles carry a generation and reject stale access. The hardware texture probe supports one linear guest RGBA8 mip. Compressed formats, swizzling, multi-mip resources and texture interop lifetimes remain open.
- Physical backing counts are logical byte-array sizes. Process memory, residency, and VRAM need separate instrumentation.
- The Rust hardware path and standalone GPU probe use committed buffers, one direct queue, legacy barriers, and a final fence. They passed validation on one adapter with the D3D12 debug layer enabled. Their recording implementation is shared. The independent probe supplies its own input and output checks.
- Sparse sessions are synchronous and capped at 16 stages, three buffers and two physical slots. Allocation across sessions and independent retire queues remain open.
- Residency is measured on node 0 in a single-adapter worker. The artificial local cap only steers the test's policy. The worker can repeat eviction and restoration within one session. Ongoing budget monitoring and migration across workloads remain open.
- The cross-queue worker handles up to two jobs in each batch. A session retains resources across up to 32 batches in one process, including separately submitted requests. Each request waits for both fences. Resources do not survive a worker exit. The calibrated intervals showed no upload/compute overlap in ten small and fifteen wider captures on GTX 1660. Correlation is approximate and can drift when the GPU is idle.
- The Monitor shows local simulation, captured GPU queue timing, and captured DXGI budgets and placements. The follow view retains 30 observed reports in memory. Integration with persistent runtime telemetry remains open.
- The C ABI supports one synchronous 4,096-byte workload. External runtime adapters and caller-owned D3D12 resources remain unimplemented.
