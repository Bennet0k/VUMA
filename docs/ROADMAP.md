# Roadmap

| Phase | Intended result | Current checkpoint |
| --- | --- | --- |
| 0 · 0.0.1-alpha | Research and foundation | Foundation verified. Final license decision remains open. |
| 1 · 0.1 | CPU runtime | Buffer/page milestone tested. Separate resource registry remains open. |
| 2 · 0.2 | Lazy proof of concept | Current phase. Synthetic correctness and transfer savings verified. Dirty-tracking profiling and epochs remain open. |
| 3 · 0.3 | Real GPU backend | Standalone GTX 1660 compute probe passed. Next, connect buffer transfers and completion tokens to the Rust runtime. |
| 4 · 0.4 | Sparse UMA | Validate one reserved buffer, sparse mapping, and fence-safe tile reuse. |
| 5 · 0.5 | Placement and residency | Measure budget pressure, eviction, migration, and staged fallback. |
| 6 · 0.6 | Asynchronous execution | Validate dependency graph, overlapping queues, and backpressure. |
| 7 · 0.7 | Monitor | Synthetic dashboard available. Live telemetry, replay, and diagnostic views pending. |
| 8 · 0.8 | Compatibility integration | Validate one resource class behind a reversible adapter. |
| 9 · 0.9-beta | Stabilization | Cross-vendor tests, stress tests, performance profiling, and packaging. |
| 10 · 1.0 | Stable runtime | Publish the API, measured compatibility scope, and reproducible results. |

## Phase 0 · Research and foundation

- [x] Verify Rust, MSVC, Windows SDK, DXC, and the D3D12 debug layer.
- [x] Build the Cargo workspace and add scripts for builds, tests, and hardware checks.
- [x] Document the memory model, architecture, development rules, and platform constraints.
- [ ] Select the final project license after reviewing integration requirements.

The foundation supports daily development and verification.

## Phase 1 · CPU runtime

- [x] Reserve aligned guest address ranges and validate bounds and overflows.
- [x] Register physical pages and allocate backing on demand.
- [x] Map and unmap pages, enforce access permissions, and support aliases.
- [x] Reject stale and foreign handles and prevent destruction of mapped pages.
- [x] Run the canonical Reference and Eager shadow models with unit and integration tests.
- [ ] Introduce a dedicated resource registry with resource IDs, generations, and explicit lifetimes. The current buffer API uses allocation handles.

The CPU buffer milestone is tested. The resource registry remains an open Phase 1 item.

## Phase 2 · Lazy coherency proof of concept

- [x] Track the authoritative side and a contiguous dirty interval per logical page.
- [x] Synchronize ranges on demand and preserve unaffected bytes on partial writes.
- [x] Compare Reference, Eager, and Lazy on a deterministic workload and fixed-seed mixed operations with aliases.
- [x] Report upload/readback counts and bytes in CLI, benchmark, and Monitor. The synthetic workload cut readbacks from two to one and readback bytes from 4096 to 3072.
- [ ] Profile dirty-tracking overhead. Compare the current interval against a 4 KiB bitmap on disjoint writes within a 64 KiB page and on writes through aliases.
- [ ] Add explicit CPU/GPU epochs and test when a transferred copy becomes current. The current proof of concept executes synchronously.

**Current work is Phase 2.** Its base correctness and transfer-reduction milestone passed. The Phase 3 D3D12 probe ran ahead on a GTX 1660 with the debug layer enabled. Connecting real GPU transfers and fence completion to the Rust runtime remains a Phase 3 deliverable. The workspace version is still `0.0.1-alpha`.
