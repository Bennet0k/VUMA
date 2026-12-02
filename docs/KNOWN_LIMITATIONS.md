# Known limitations

- The Rust runtime covers explicit byte-buffer access and serialized calls. GPU operations inside this runtime are simulated.
- Guest virtual addresses and IDs increase monotonically. A long-lived runtime needs virtual-range reuse and generation-aware recycling.
- Dirty tracking defaults to one bounding interval per logical page. An opt-in 4 KiB bitmap avoids clean gaps at the cost of copying full chunks and potentially using more transfers. Reads synchronize all dirty runs of each touched page.
- Buffer resources currently use the allocation handle directly. Dedicated resource generations, layouts, and lifetimes are pending.
- Physical backing counts are logical byte-array sizes. Process memory, residency, and VRAM need separate instrumentation.
- The standalone GPU probe uses committed buffers, one direct queue, legacy barriers, and a final fence. It passed validation on one adapter with the D3D12 debug layer enabled.
- The Monitor supports the local synthetic dashboard. Live runtime sessions, playback, and GPU timing are pending.
- External runtime adapters remain unimplemented.
