# Known limitations

- The Rust runtime covers explicit byte-buffer access and serialized calls. Its CPU backends simulate GPU operations. The isolated D3D12 worker implements a separate synchronous path for a fixed 4,096-byte compute workload.
- Guest virtual addresses and IDs increase monotonically. A long-lived runtime needs virtual-range reuse and generation-aware recycling.
- Dirty tracking defaults to one bounding interval per logical page. An opt-in 4 KiB bitmap avoids clean gaps at the cost of copying full chunks and potentially using more transfers. Reads synchronize all dirty runs of each touched page.
- Buffer resources currently use the allocation handle directly. Dedicated resource generations, layouts, and lifetimes are pending.
- Physical backing counts are logical byte-array sizes. Process memory, residency, and VRAM need separate instrumentation.
- The Rust hardware path and standalone GPU probe use committed buffers, one direct queue, legacy barriers, and a final fence. They passed validation on one adapter with the D3D12 debug layer enabled. Their recording implementation is shared. The independent probe supplies its own input and output checks.
- A separate reserved-buffer experiment verifies one mapped tile and two sequential virtual offsets. A shared tile pool and sparse mappings in the Rust runtime remain open.
- The Monitor supports the local synthetic dashboard. Live runtime sessions, playback, and GPU timing are pending.
- External runtime adapters remain unimplemented.
