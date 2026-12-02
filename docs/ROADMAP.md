# Roadmap

| Phase | Intended result | Current checkpoint |
| --- | --- | --- |
| 0 · 0.0.1-alpha | Research and foundation | Workspace and platform research available. |
| 1 · 0.1 | CPU runtime | Buffer/page model implemented and tested. Separate resource registry pending. |
| 2 · 0.2 | Lazy proof of concept | Correctness and transfer reduction verified for the synthetic buffer. Epochs and dirty tracking profiling pending. |
| 3 · 0.3 | Real GPU backend | Standalone GTX 1660 compute probe passed. Next, connect buffer transfers and completion tokens to the Rust runtime. |
| 4 · 0.4 | Sparse UMA | Validate one reserved buffer, sparse mapping, and fence-safe tile reuse. |
| 5 · 0.5 | Placement and residency | Measure budget pressure, eviction, migration, and staged fallback. |
| 6 · 0.6 | Asynchronous execution | Validate dependency graph, overlapping queues, and backpressure. |
| 7 · 0.7 | Monitor | Synthetic dashboard available. Live telemetry, replay, and diagnostic views pending. |
| 8 · 0.8 | Compatibility integration | Validate one resource class behind a reversible adapter. |
| 9 · 0.9-beta | Stabilization | Cross-vendor tests, stress tests, performance profiling, and packaging. |
| 10 · 1.0 | Stable runtime | Publish the API, measured compatibility scope, and reproducible results. |
