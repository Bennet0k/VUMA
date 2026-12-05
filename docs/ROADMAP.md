# Roadmap

The current priority is to develop VUMA's memory manager and make it responsible for allocation, placement, migration, and retirement. The immediate work is in phases 5 and 8. Routine checks still accompany code changes. The broader [validation campaign](#deferred-validation-campaign) comes after memory management and runtime integration are in place.

| Phase | Intended result | Current checkpoint |
| --- | --- | --- |
| 0 · 0.0.1-alpha | Research and foundation | Foundation verified. MPL-2.0 selected and recorded. |
| 1 · 0.1 | CPU runtime | Buffer/page model and generation-checked resource registry tested. |
| 2 · 0.2 | Lazy proof of concept | Complete. CPU/GPU epochs, all three dirty trackers, and the synthetic comparison are verified. |
| 3 · 0.3 | Real GPU backend | Complete for the synchronous committed-buffer workload. Rust CLI and standalone probe passed on GTX 1660 with debug validation. |
| 4 · 0.4 | Sparse UMA | A bounded Rust-controlled pool verified six shared slots across four live buffers. The committed control also passed. |
| 5 · 0.5 | Placement and residency | DXGI budget policy, staged fallback, and fence-safe victim selection passed on GTX 1660. Continuous runtime migration remains open. |
| 6 · 0.6 | Asynchronous execution | Rust schedules two queues with bounded admission and verified resource reuse across batches. Three larger workloads passed calibrated timing checks. A bounded pool retains one GPU worker across independent sessions. |
| 7 · 0.7 | Monitor | Synthetic dashboard, hardware replay and a local live capture feed are available. The follow view retains 30 captures. File replay covers queue sessions, DXGI residency, and sparse mappings. |
| 8 · 0.8 | Compatibility integration | Verified single-buffer and queue C ABI calls with a native client. External runtime integration remains open. |
| 9 · 0.9-beta | Stabilization | The hardware suite, 32-batch queue stress, and local Windows package passed on GTX 1660. Cross-vendor tests and broader profiling remain open. |
| 10 · 1.0 | Stable runtime | Publish the API, measured compatibility scope, and reproducible results. |

## Phase 0 · Research and foundation

- [x] Verify Rust, MSVC, Windows SDK, DXC, and the D3D12 debug layer.
- [x] Build the Cargo workspace and add scripts for builds, tests, and hardware checks.
- [x] Document the memory model, architecture, development rules, and platform constraints.
- [x] Select and record the project license, MPL-2.0.

The foundation supports daily development and verification.

## Phase 1 · CPU runtime

- [x] Reserve aligned guest address ranges, reuse released ranges, and validate bounds and overflows.
- [x] Register physical pages and allocate backing on demand.
- [x] Map and unmap pages, enforce access permissions, and support aliases.
- [x] Reject stale and foreign handles and prevent destruction of mapped pages.
- [x] Run the canonical Reference and Eager shadow models with unit and integration tests.
- [x] Introduce a dedicated resource registry with generation-checked buffer IDs and explicit lifetimes.

The CPU buffer milestone is tested. The hardware compute and sparse workloads use the checked buffer API.

## Phase 2 · Lazy coherency proof of concept

- [x] Track the authoritative side and a contiguous dirty interval per logical page.
- [x] Synchronize ranges on demand and preserve unaffected bytes on partial writes.
- [x] Compare Reference, Eager, and Lazy on a deterministic workload and fixed-seed mixed operations with aliases.
- [x] Report upload/readback counts and bytes in CLI, benchmark, and Monitor. The synthetic workload cut readbacks from two to one and readback bytes from 4096 to 3072.
- [x] Profile the interval, 4 KiB bitmap, and capped exact ranges on disjoint writes, alias writes, and nearby writes. Measure metadata updates separately from synchronization. [Benchmark report](BENCHMARKING.md#dirty-tracking-comparison)
- [x] Track explicit CPU/GPU epochs per physical page. Verify that aliases share epochs and that a destination advances only after the synchronous transfer completes.

**Phase 2 is complete for the synchronous CPU proof of concept.**

## Phase 3 · Real GPU backend

- [x] Run a real upload, two compute dispatches, and one final readback through Rust CLI.
- [x] Publish the host copy after checking fence completion and all 4,096 bytes against CPU Reference.
- [x] Report hardware and simulated transfer counts separately.
- [x] Reject an unsignaled GPU fence without publishing a result, and relinquish the isolated worker process without reusing its resources.
- [x] Verify the standalone probe and Rust path with the D3D12 debug layer on GTX 1660.
- [x] Feed the recorded dirty runs to D3D12 buffer copies and publish the destination epoch after confirmed readback.
- [x] Reuse one native buffer across verified patches and reseed a replacement from the last verified data after a failed fence.

Phase 3 covers a synchronous committed-buffer workload and a persistent dirty-copy buffer with fence-verified recovery. The workspace version is still `0.0.1-alpha`.

## Phase 4 · Sparse UMA

- [x] Query tiled-resource support and validate a four-tile reserved buffer using one backing tile.
- [x] Wait for the first fence before moving the physical tile to a different virtual offset. Verify each readback with a different payload.
- [x] Pass the committed-buffer control using the same two offsets and payloads.
- [x] Run a Rust-owned tile layout with two live allocations and publish the host remapping after both fences and readbacks are verified. Preserve the committed path.
- [x] Verify two shared heap slots, reusing one after fence 1 while the other allocation stays live and retains its data.

- [x] Keep one tile heap across four Rust-planned stages. Rotate two physical slots among three live buffers and validate retained data at every stage.
- [x] Configure a larger shared pool and verify independent updates to tiles within the same resource.

A live worker accepts each stage after the previous readback. Rust preserves physical assignments when the caller reorders retained tiles. The session remains bounded and accepts one stage at a time. The worker supports up to eight buffers and backing slots. Pooling across worker lifetimes and cross-vendor validation remain open.

## Phase 5 · Placement and residency

- [x] Query actual local and non-local segment budget and usage from the selected DXGI adapter.
- [x] Choose a committed GPU buffer only when the observed local headroom and the local policy cap allow it.
- [x] Exercise `Evict` and `MakeResident` on a completed local buffer and verify that readback preserves the data.
- [x] Force the upload-heap path with an artificial zero local cap. Keep the system budget and reservations untouched.
- [x] Select a completed, unpinned victim using a fresh DXGI snapshot. Verify both pinned variants, resident admission with spare capacity, and staged admission under a zero local cap.
- [x] Feed fresh local and non-local DXGI budgets to Rust before each placement decision and verify two eviction and restoration cycles in one worker session.
- [x] Apply live admission to a byte buffer while preserving a pinned native RGBA8 texture.
- [x] Subscribe to OS DXGI budget notifications before placement decisions and fall back to a budget query after a bounded wait.
- [x] Accept caller-supplied payloads and local caps in a bounded residency session. Verify an eight-request sequence and both restoration cycles on D3D12.
- [x] Apply one live budget to two independent payload streams in one worker. Verify victim selection, staged fallback, and unchanged bytes before reuse after restoration.
- [x] Let a caller generate its next request after observing live budget and verified progress. Confirm cancellation at a request boundary.
- [x] Evict and restore a VUMA-owned shared allocation around independent GPU work, gated by consumer fences.
- [x] Repeat shared-buffer eviction and restoration on the same allocation while a separate process uses the GPU between handoffs.
- [x] Verify two live shared allocations surviving overlapping eviction windows with distinct data.
- [x] Apply a common resident-byte cap to shared migration and verify that eviction makes room for a different allocation.
- [x] Confirm retirement of evicted shared allocations without requiring space to restore them.
- [x] Drive alternating shared-buffer residency from workload requests under a one-buffer cap.
- [x] Serve arbitrary shared-buffer requests under a one-buffer cap and reuse residency across consecutive requests to the same slot.
- [x] Select least-recently-used shared allocations for eviction and coordinate restoration requests under a common cap in a bounded session.
- [x] Preserve completed client writes across shared-buffer eviction and restoration under the common cap.
- [x] Preserve external compute shader writes across eviction and restoration under the common cap.
- [x] Drive shared shader migration with live requests beyond one fixed batch, streaming eviction confirmations.
- [x] Verify ongoing shared-buffer migration with one external client reusing a GPU queue across the complete test workload.
- [x] Run the persistent shader client without client-owned buffers, with VUMA allocating the workload and diagnostic readback buffers.
- [x] Expose live shader residency through the native adapter and verify a C++ caller using the DLL.
- [x] Admit and restore all shared buffers required by one shader dispatch as a group under the common cap.
- [x] Return fenced GPU output bytes through VUMA-owned readback storage for external dispatches.
- [ ] Integrate ongoing migration with independent runtime workloads outside the bounded worker.
- [ ] Use the mixed-heap plan to allocate buffers and RGBA8 textures in a shared heap. Keep their allocations live until the GPU fences confirm they can be reused.

## Phase 6 · Asynchronous execution

- [x] Use D3D12 queue waits to hand off upload, compute, and readback between dedicated queues.
- [x] Bound each Rust queue instance to one active batch of up to two jobs and return backpressure while busy.
- [x] Verify two different hardware outputs against CPU Reference and require both final fences.
- [x] Measure cross-queue timing with calibrated GPU timestamps. No overlap was observed across ten captures of the small workload.
- [x] Lower a Rust dependency graph into hardware fence waits and signals. Reject invalid dependencies before submission.
- [x] Reuse the same queues, buffers and command allocators over two hardware batches after their fences complete.
- [x] Verify two buffers at sizes up to 8 MiB per job and measure calibrated compute/upload overlap.
- [x] Compare incremental submissions with two queues released behind a common start fence.
- [x] Keep resources across independent host requests within one worker and require fresh fences for each reply.
- [x] Discard a failed worker and verify successful output after reopening a session.
- [x] Reuse one worker across 32 independently opened sessions and confirm rotation to a fresh generation at the limit.

## Phase 7 · Monitor

- [x] Capture verified hardware queue timings as local JSON and replay them in the desktop Monitor.
- [x] Follow successive verified local report replacements via a desktop timer.
- [x] Browse previously received captures while the feed continues.
- [x] Replay a verified five-step DXGI placement and residency session.
- [x] Replay sparse mapping calls, buffer accesses, and committed controls by completed fence.
- [x] Import a multi-batch queue session and browse each verified batch with its own calibrated timings.


## Phase 8 · Compatibility integration

- [x] Define a versioned C ABI for one caller-owned buffer and test it from an independent native program.
- [x] Verify D3D12 output with the debug layer and confirm that a missing worker and an unsignaled GPU fence leave input available for CPU fallback.
- [x] Verify a single-mip RGBA8 round trip and a rectangular update across different guest and D3D12 row pitches.
- [x] Verify four RGBA8 mip levels and replace one level while preserving the other three.
- [x] Verify a single-mip BC1 round trip and a block-aligned rectangle update with different guest and D3D12 row pitches.
- [x] Verify five BC1 mip levels down to 1 × 1 and replace the final level while preserving the other four.
- [x] Verify native queue handles, fence receipts, and worker restart without changing caller data on failure.
- [x] Verify the optional native residency entry point from a separate C++ client and from the extracted Windows package.
- [x] Open a caller-owned D3D12 buffer on the same adapter. Verify producer fences, byte-exact readback, and reuse by the owner from a separate process.
- [x] Verify guarded writeback to a caller-owned buffer and a separate return fence. Reject an update with stale input or an already completed fence.
- [x] Verify a 4 KiB fenced writeback using the allocator and command queue of a separately built external Windows runtime.
- [x] Apply two disjoint patches to an external runtime's shared buffer, report actual GPU write bytes, and preserve the rest of the buffer.
- [x] Measure the end-to-end wall time of full and partial shared-buffer writes using identical data changes.
- [x] Reuse the shared-buffer worker across handoffs and compare live timings with fresh workers.
- [x] Patch a window inside a larger caller-owned allocation and verify the untouched neighboring bytes.
- [x] Reuse one transfer session for multiple windows of the same caller-owned allocation.
- [x] Allocate and retire a shared D3D12 buffer in VUMA with live budget and caller-cap admission. Verify access from a separate process.
- [x] Import a VUMA-owned buffer into a separately built Windows runtime, verify readback on its command queue, and retire the original allocation.
- [x] Require a separate consumer fence to confirm retirement of a VUMA-owned shared buffer.
- [x] Confirm retirement when an external runtime signals the consumer fence from its own GPU queue.
- [x] Allocate and initialize a larger shared buffer under a cap based on the driver's allocation size.
- [x] Apply an aggregate cap to simultaneously live shared allocations and retain unconfirmed charges.
- [x] Recover a shared allocation charge after a client error when the GPU confirms retirement.
- [x] Expose fenced VUMA-owned allocations to native clients and verify admission and retirement from a separately built C++ client.
- [x] Run an existing external compute workload with its shader-writable memory allocated and retired by VUMA, and compare with its original allocator.
- [x] Allocate and retire all three shader-bound buffers in an existing external compute workload under one VUMA pool cap.
- [x] Move upload and readback for the external compute test to VUMA, and verify all output bytes and untouched padding.
- [x] Verify a full external compute result in one shared-buffer readback and reject a read that crosses the allocation boundary.
- [x] Verify the six mock C bridge scenarios locally without a GPU.
- [x] Verify repeated dispatches in one external compute session with one runtime queue and VUMA-managed residency and retirement.
- [x] Alternate two differently sized compute jobs in one external runtime session and verify preserved output and retirement under pressure.
- [x] Expose grouped shader residency through the native adapter and verify admission and fencing from C++.
- [x] Run grouped shaders through the native adapter and return results via VUMA-owned GPU readback.
- [x] Verify grouped scheduling and output readback through the dynamically loaded DLL in an independent compute workload.
- [x] Repeat the independent grouped compute check using the extracted Windows x64 release DLL and shared worker.
- [x] Alternate two distinct compute pipelines on one runtime queue with VUMA handling allocation, residency, readback, and retirement for their shared buffers.
- [x] Allocate and retire one VUMA-owned RGBA8 texture across a fenced D3D12 handoff.
- [x] Evict and restore a fenced shared RGBA8 texture and verify all restored pixels before the next handoff.
- [x] Preserve a client-written RGBA8 texture rectangle and untouched pixels through eviction and restoration.
- [x] Preserve a shared render target across eviction and restore after a fenced graphics clear.
- [x] Preserve offscreen vertex and pixel shader output in an evicted and restored VUMA-owned render target.
- [x] Copy a restored VUMA frame into a DXGI back buffer and verify the resulting pixels.
- [x] Expose single-target RGBA8 migration through the native adapter and verify the extracted Windows package.
- [x] Support and verify shared RGBA32F render targets through native fenced migration.
- [x] Verify an independent runtime draw with a VUMA-owned RGBA32F target, restored pixels, and pre-draw budget fallback.
- [x] Read back the independent runtime frame through VUMA-owned storage both before eviction and after restoration.
- [x] Route vertex and shader buffer allocation, target storage, and readback through VUMA for a non-indexed external draw.
- [x] Verify an indexed external graphics draw with VUMA allocating and retiring the index buffer.
- [x] Bind a VUMA-owned RGBA8 input texture in an independent pixel shader and verify the resulting frame and retirement.
- [x] Apply one pre-dispatch resident cap to target, sampled texture, and buffer allocation sizes.
- [x] Calculate a separate temporary GPU memory peak for one serial draw and verify pre-draw fallback at a lower staging cap.
- [x] Reserve resident and staging allowances together across submissions. Verify concurrent admission without a GPU and verify fallback and readmission in the independent graphics test.
- [x] Hold two VUMA-owned frames on separate D3D12 queues, verify pre-draw fallback for a third frame, and recover capacity after confirmed retirement.
- [x] Add an in-repository GPU regression for two live render targets with distinct pixels, denied third admission, and recovered capacity.
- [x] Preserve successive frame updates across multiple fenced migrations of one shared render target and reject a stale consumer fence.
- [x] Verify repeated RGBA32F render target migration through the Windows DLL from a native client.
- [x] Verify three distinct independent runtime frames through repeated migration of one VUMA render target, including pre-draw fallback at zero resident cap.
- [ ] Integrate the verified handoff with an external runtime's normal workloads and transfer allocation, placement, and retirement decisions to VUMA.


## Phase 9 · Stabilization

- [x] Verify automated CPU workspace checks on Windows and Linux.
- [x] Run nine hardware checks with the D3D12 debug layer and save individual logs and a structured summary.
- [x] Stress two sets of resources and allocators across 32 fence-ordered batches in one worker.
- [x] Measure and publish host-side timings for fresh and pooled queue workers.
- [x] Verify the standalone D3D12 compute workload on the Windows WARP software adapter.
- [x] Allow the hardware suite to enumerate and select a physical DXGI adapter.
- [x] Add an explicit vendor guard and local per-check timing export for cross-vendor runs.
- [x] Package a local Windows x64 build and verify CPU, D3D12, and C ABI checks after extraction.


## Phase 10 · Stable runtime

- [x] Document the current alpha API entry points, verified platforms, and reproducible checks. [Compatibility](COMPATIBILITY.md)
- [x] Define the Windows x64 C interface proposed for the first stable release and document its compatibility policy.
## Deferred validation campaign

Start this block after VUMA owns the memory lifecycle for ordinary workloads in the external runtime. Use the results to establish the supported configurations for release.

- [ ] Run the live shader bridge C contract scenarios and add them to CI.
- [ ] Verify swap-chain presentation on a supported desktop session.
- [ ] Run end-to-end workloads with the external runtime and verify that VUMA owns allocation, placement, migration, and retirement.
- [ ] Verify on additional physical GPU vendors, starting with AMD and Intel, and record the driver matrix. [Run procedure](DEVELOPMENT_SETUP.md#cross-vendor-hardware-run)
- [ ] Run broader profiling and collect the remaining platform and runtime integration results before a stable release.
