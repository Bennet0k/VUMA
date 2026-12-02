# Known limitations

- The Rust runtime covers explicit byte-buffer access and serialized calls. Its CPU backends simulate GPU operations. The isolated D3D12 worker implements a separate synchronous path for a fixed 4,096-byte compute workload.
- Guest virtual addresses and IDs increase monotonically. A long-lived runtime needs virtual-range reuse and generation-aware recycling.
- Dirty tracking defaults to one bounding interval per logical page. An opt-in 4 KiB bitmap avoids clean gaps at the cost of copying full chunks and potentially using more transfers. Reads synchronize all dirty runs of each touched page.
- Buffer resources currently use the allocation handle directly. Dedicated resource generations, layouts, and lifetimes are pending.
- Physical backing counts are logical byte-array sizes. Process memory, residency, and VRAM need separate instrumentation.
- The Rust hardware path and standalone GPU probe use committed buffers, one direct queue, legacy barriers, and a final fence. They passed validation on one adapter with the D3D12 debug layer enabled. Their recording implementation is shared. The independent probe supplies its own input and output checks.
- Sparse mapping covers a standalone probe and a Rust-driven two-buffer test. The shared heap holds two slots for the fixed test plan. Persistent pooled allocations and independent retire queues remain open.
- Residency is measured on node 0 in a single-adapter worker. The artificial local cap only steers the test's policy. It does not model system-wide pressure or a long-running migration policy.
- The cross-queue worker handles up to two jobs in each batch. The session test retains resources across two batches in one process. The calibrated intervals showed no upload/compute overlap in ten small hardware captures. Correlation is approximate and can drift when the GPU is idle.
- The Monitor supports the local synthetic dashboard. Live runtime sessions, playback, and GPU timing are pending.
- The C ABI supports one synchronous 4,096-byte workload. External runtime adapters and caller-owned D3D12 resources remain unimplemented.
