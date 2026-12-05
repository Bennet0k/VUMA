# Changelog

## 0.0.1-alpha

- Reclaim completed queued ranges automatically when placing a new tracked buffer.

- Collect multiple retired buffer ranges with one consumer fence query.

- Assign per-buffer retirement signal values and validate them on release.

- Add a native example mode that reuses a VUMA buffer range between GPU submissions.

- Expose tracked arena range reuse through the C adapter.

- Reuse individual ranges in Rust buffer arenas after the owning worker confirms the GPU fence.

- Query incremental buffer sizes in the D3D12 worker that already owns the heap.

- Expose incremental buffer placement through the native adapter.

- Assign new buffer offsets incrementally inside a persistent VUMA heap.

- Reject impossible packed requests before launching a worker and treat memory exhaustion during heap creation as a pre-publication budget denial.

- Keep native example resources under VUMA by using dedicated heaps when a mixed heap is unsupported.

- Pack texture-only native requests in a dedicated heap without requiring D3D12 Resource Heap Tier 2.

- Pack buffer-only native requests in a dedicated heap without requiring D3D12 Resource Heap Tier 2.

- Accept texture-only requests in the automatic mixed-heap placement API.

- Check the same RGBA8 texture round trip in both allocation paths of the native example.

- Expose a consistent shared-pool budget snapshot to native runtimes.

- Check a pending retirement fence in the worker that owns the heap.

- Allow runtimes to change the shared memory pool cap while allocations remain live.

- Add an opt-in runtime allocation fallback to the packed mixed-heap example.

- Allow a persistent heap close to be retried while the final GPU signal is pending.

- Accept packed mixed-heap buffers below 4 KiB and charge their driver-reported allocation size.

- Query all packed mixed-heap resource sizes and alignments in one worker launch for native requests.

- Report unsupported mixed heaps separately from budget denials and hardware failures.

- Give the final queued GPU fence signal a bounded wait before retiring a mixed D3D12 heap.

- Allow physical D3D12 workers to select the same adapter by LUID as an independent runtime.

- Add a native integration example that submits work using a buffer and texture placed in one VUMA heap.

- Return VUMA-assigned buffer and texture offsets when a native runtime opens a packed mixed heap.

- Assign non-overlapping buffer and texture offsets in Rust when opening a persistent mixed D3D12 heap.

- Keep native mixed-heap leases alive across submissions and retire them through the shared heap close operation.

- Expose scoped mixed buffer and RGBA8 heap leases through an optional C adapter export.

- Allocate a shared D3D12 Tier 2 heap from a mixed buffer and RGBA8 placement plan and retain its budget charge until the consumer confirms retirement.

- Plan buffer and RGBA8 texture placement in a single D3D12 Tier 2 heap.

- Verify allocation, tail aliasing, and retirement of a persistent 64 MiB D3D12 heap through the C adapter.

- Plan placed-buffer widths up to 64 MiB using the D3D12 driver.

- Verify an independent runtime's normal placed-resource entry point on a persistent VUMA heap.

- Verify GPU data inheritance in placed buffers opened through the persistent native heap API.

- Open and close persistent placed-buffer heaps from native clients.

- Add a persistent Rust handle for named D3D12 placed-buffer heaps.

- Expose fenced shared placed-buffer heaps through the C adapter.

- Allocate named D3D12 buffer heaps under VUMA's pool and retire them after consumer completion.

- Feed the Rust heap plan into the cross-process D3D12 overlap test.

- Add a Rust API to plan overlapping buffer placements under a single heap cap.

- Size and validate overlapping D3D12 buffer placement using driver allocation information.

- Require a shared completion fence before the overlap probe retires the D3D12 heap.

- Verify cross-process inheritance of overlapping D3D12 buffer data.

- Verify overlapping D3D12 buffers through an imported shared heap.

- Verify data survives an overlapping D3D12 placed buffer after the first resource is released.

- Verify that a reference buffer's shared backing survives until the last alias is removed.

- Verify independent compute submissions with persistent buffers opened through the packaged C adapter.

- Validate persistent buffer inputs before copying them and propagate thread startup failures.

- Verify memory remains charged after a persistent Rust handle is dropped without GPU completion.

- Check the GPU fence and reclaim confirmed persistent buffer charges when a Rust handle is dropped.

- Verify native buffer closure without a consumer fence signal.

- Verify that a distinct native buffer can use pool capacity reclaimed after retirement.

- Clarify persistent buffer close and DLL lifetime rules for native clients.

- Report an incomplete GPU fence explicitly during shared buffer retirement.

- Verify persistent VUMA buffers across two independent runtime compute submissions with the extracted Windows x64 worker.

- Verify native persistent buffer admission when the shared pool is full.

- Verify persistent C buffer handles using the extracted Windows x64 package.

- Verify native persistent buffer failure accounting when the consumer fence is missing.

- Expose persistent shared shader buffers through the C adapter and a shared pool.

- Add native shared allocation pool handles for the forthcoming persistent buffer interface.

- Preserve worker diagnostics when persistent buffer reuse fails.

- Add a persistent Rust handle for a VUMA-owned shared shader buffer.

- Document existing resident buffer reuse and remaining persistent lease work.

- Document persistent resource and aliasing requirements for normal runtime integration.

- Record independent runtime triangle-edge shader validation using VUMA-managed draw resources.

- Record independent runtime pixel-survival test results with VUMA-managed draw resources.

- Record an existing independent runtime shader-recompilation graphics test using VUMA-managed resources.

- Expose current graphics pool reservations for local diagnostics.

- Record independent runtime validation of three distinct frames across repeated VUMA render-target migrations.

- Export repeated RGBA32F render target migration through the native adapter.

- Reuse one VUMA-owned RGBA32F render target and its shared handles across a sequence of fenced evictions and restores.

- Add a public D3D12 regression test for two live RGBA32F render targets and budget recovery after retirement.

- Verify two queued graphics submissions, third-frame fallback, and retirement under shared limits in an independent D3D12 runtime.

- Reserve resident and temporary graphics memory together across submissions sharing a budget pool.

- Estimate the peak GPU upload and readback allocations for one serial graphics submission and release completed uploads early.

- Plan texture and shader buffer allocations for one graphics submission against a common byte cap.
- Record a VUMA-owned shader-readable texture in an independent graphics draw.
- Record VUMA ownership of index buffers in an independent graphics draw.
- Record VUMA ownership of vertex and shader buffers in an independent graphics draw.
- Record independent graphics verification using VUMA-owned readback before and after render-target migration.
- Record independent graphics validation using a VUMA-owned RGBA32F render target.
- Support RGBA32F render target migration in Rust and the native adapter.
- Export fenced RGBA8 render-target migration from the native adapter and include the texture worker in the Windows package.
- Verify frame pixels copied from a VUMA-owned texture into a DXGI composition back buffer.
- Verify a separate graphics client's vertex and pixel shader output across shared render-target migration.
- Migrate a shared RGBA8 render target after a fenced write by a graphics client.
- Preserve client pixel updates across eviction and restoration of a shared RGBA8 texture.
- Evict and restore a VUMA-owned shared RGBA8 texture between fenced consumer handoffs.
- Allocate, seed, share, and retire a VUMA-owned single-mip RGBA8 D3D12 texture.
- Record independent runtime validation with two distinct compute pipelines under shared residency pressure.
- Verify the independent compute workload with the extracted Windows x64 DLL and shared worker.
- Record external compute validation through the dynamically loaded ABI 1 adapter.
- Export VUMA-owned shared readback for native clients and preserve caller output on failure.
- Export grouped shader buffer admission through the native adapter API.
- Record mixed-size external compute dispatches using one queue and VUMA-managed residency.
- Record a persistent external compute session with a reused queue, output eviction, recovery and retirement.
- Return shared GPU output through VUMA-owned readback storage for runtime callers.
- Admit multiple shader buffers together and keep requested resident buffers protected from eviction.
- Run the standalone C bridge contract in Ubuntu CI and document the verified MSVC invocation.
- Add an optional DXGI vendor check and per-check CSV timings to the hardware suite.

- Export a live shader residency session through the native VUMA adapter API.
- Move shader client readback buffers to VUMA verification so the external fixture only imports workload buffers.
- Verify live shader residency with one independent D3D12 client retaining its command queue for the entire workload.
- Accept live shader buffer requests past the fixed 32-request batch, with streaming eviction reports and an inactivity timeout.
- Preserve writes made by D3D12 compute shaders when VUMA evicts and restores shared UAV buffers.
- Support migration of copy-writable shared buffers by verifying the most recent completed payload after restoration.
- Keep multiple shared buffers resident and evict least-recently-used allocations only when the next request needs space.
- Accept arbitrary ordered requests across up to eight shared buffers. Repeated access advances the fence without evicting the buffer.
- Schedule alternating requests for two shared buffers under a one-buffer residency cap.
- Allow a pooled shared buffer to retire after confirmed eviction without making it resident again.
- Apply the shared allocation pool cap to migration, releasing the charge after eviction and reserving it before restoration.
- Verify overlapping eviction of two VUMA-owned shared buffers and restore their distinct payloads.
- Support up to 32 eviction and restoration cycles for one shared allocation, with a new consumer fence value required at each handoff.
- Verified eviction and restoration of a VUMA-owned shared allocation around independent GPU work.

- Added bounded shared-buffer reads of up to 1 MiB in one verified transfer.

- Verified VUMA-managed initialization and readback for an external compute workload using three shared shader buffers.

- Included shader-writable buffers in aggregate shared-allocation accounting and verified three such buffers in one external compute workload.

- Added same-adapter shared buffers for shader writes and verified one in an external runtime's existing compute workload.

- Exposed fenced VUMA-owned shared allocations through an optional native DLL entry point.

- Return shared memory budget after confirmed GPU retirement even when the client reports an application error.

- Added aggregate accounting for concurrent VUMA-owned shared allocations, with conservative handling of unconfirmed retirement.

- Added fenced shared allocations of up to 1 MiB, with full initialization checks and bounded reads from inside larger buffers.

- Verified VUMA-owned buffer retirement using a signal submitted on an external runtime's D3D12 queue.

- Added a consumer completion fence for confirmed retirement of VUMA-owned shared buffers.

- Verified a fenced readback of a VUMA-owned buffer on an external runtime's own D3D12 queue.

- Added a VUMA-owned shared D3D12 buffer with budget admission, verified initialization, and scoped release.

- Added multiple window offsets to a persistent shared-buffer transfer session.

- Added bounded patches to 4 KiB windows inside larger caller-owned D3D12 buffers.

- Reused the shared-buffer session's copy queue and staging buffers, with a new verified queue fence for each transfer.

- Reuse one D3D12 worker and device for up to 32 shared-buffer patches, with a measured comparison against fresh workers.

- Added a repeatable wall-time comparison of full and partial writes to a caller-owned D3D12 buffer.

- Copy only selected byte ranges when patching a caller-owned D3D12 buffer, with full-buffer verification and an exact write-byte count.

- Verified guarded writeback through an external runtime's own GPU allocation and queue, and added a regression check for fence closure after owner exit.

- Added guarded writes to a caller-owned D3D12 buffer with a separate return fence. The Windows archive includes the shared-buffer worker.

- Verified read-only handoffs of a caller-owned D3D12 buffer across processes, including bounded producer-fence waiting and reuse by the owner.

- Exposed paired residency as an optional C ABI 1 entry point and included its D3D12 worker in the Windows package.

- Added live paired residency callbacks with fresh budget snapshots, verified progress, and cancellation between requests.

- Added a paired residency session that shares one live DXGI budget across two independently retained buffers and verifies old data before overwriting a restored buffer.

- Added bounded D3D12 residency sessions that accept a caller's ordered payloads and per-request local limits.

- Defined the Windows x64 C interface and compatibility policy planned for the first stable release.

- Added BC1 mip-chain copies and isolated replacement of a 1 × 1 level, including validation of complete blocks at the mip tail.

- Added a BC1 round trip and block-aligned rectangle update with byte checks and guest row padding preservation.

- Added live DXGI budget notifications with timed query fallback and local replay of wait outcomes.

- Verified live admission across buffers and a pinned RGBA8 texture, including staged fallback.

- Added configurable sparse pool capacity and verified multiple live tiles per resource with a six-slot shared heap.

- Preserve sparse backing slots when callers reorder logical accesses.

- Added live sparse stages driven by verified readbacks, retained-tile overwrites, and recovery after an unsignaled stage fence.

- Reused one native D3D12 allocation across multiple exact-range patches and verified reseeding after a failed receipt.

- Connected recorded dirty ranges to verified D3D12 buffer copies and checked that a missing patch fence preserves the destination epoch.

- Added a capped exact dirty-range policy and measured its metadata and transfer costs against interval and bitmap tracking.

- Drive multi-buffer admission from live DXGI budgets and verify eviction, direct placement, and staged fallback on hardware.

- Reclaim alignment padding and the released tail of guest virtual address space.

- Added DXGI adapter inventory and explicit physical adapter selection for the hardware suite.

- Added a measured comparison of incremental GPU submission and release behind a common start fence.

- Extended the C ABI with reusable queue handles and generation-scoped fence receipts. The native client verified recovery after a failed receipt.

- Added hardware verification for four RGBA8 mip levels and isolated replacement of one level.

- Added binary import checks and static C runtime linkage to the local Windows package, and documented the verified compatibility scope.

- Added per-batch GPU timestamps and playback for imported queue sessions.

- Moved repeated residency decisions into Rust, using fresh budget snapshots from the live D3D12 worker.

- Verified native C ABI recovery after an unsignaled GPU fence and added portable ABI tests for input validation and CPU output.

- Added a measured comparison of fresh and reused GPU workers, including raw host timings.

- Added Monitor replay for verified sparse mapping calls, uploads, and buffer accesses by fence.

- Added GitHub Actions checks for the CPU workspace on Windows and Linux.

- Added a one-worker D3D12 session pool with exclusive leases and bounded rotation.

- Added a separately labeled software WARP mode to the standalone D3D12 probe.

- Reuse released guest virtual ranges while preserving alignment, allocation identity, and mapping lifetimes.

- Added local DXGI residency capture and a Monitor view for usage, budgets, and placement.

- Added a verified RGBA8 texture round trip and rectangular update with guest row padding preserved.

- Added a live D3D12 queue session with bounded admission, incremental requests, and verified recovery after a worker exits before publishing its receipt.

- Added a history selector for the 30 most recent reports observed by the live Monitor.

- Added verified two-queue workloads up to 8 MiB per job and recorded 15 calibrated overlap measurements.

- Added a five-step residency session with repeated DXGI budget queries, two eviction and restoration cycles, and audited readbacks.

- Added a Rust-planned sparse session that rotates two hardware tile slots across three live buffers and checks data retained between stages.

- Added a local Windows x64 package build with SHA-256 verification and smoke tests against extracted binaries.

- Extended queue sessions to 32 batches and added a hardware stress check for fence-ordered reuse.

- Added a repeatable Windows hardware suite with isolated checks, per-check logs, and a local JSON report.

- Added a Windows x64 C ABI proof of concept with validated D3D12 output and caller-controlled CPU fallback.

- Added generation-checked sparse buffer IDs and switched hardware compute and sparse workloads to the buffer registry.

- Added a local hardware capture feed. Monitor can follow verified report replacements automatically.

- Verified reuse of D3D12 command allocators and buffer slots across two fence-ordered batches in one queue session.

- Moved the hardware queue schedule into a Rust dependency graph and added validation for cycles and fence dependencies.

- Validated adaptive eviction and restoration across multiple live buffers, with pinned and in-flight resources excluded from victim selection.

- Added calibrated D3D12 queue timestamps, local JSON capture and a hardware replay view in Monitor.

- Added a bounded two-job D3D12 workload with cross-queue fences and readbacks verified against CPU Reference.

- Added a DXGI budget and residency test with fence-ordered eviction, restoration, and a staged fallback under an artificial local policy cap.

- Validated a Rust-driven sparse workload with two live buffers, a shared tile heap, and fence-safe slot reuse.

- Added a standalone D3D12 sparse buffer probe. The GTX 1660 reused one 64 KiB heap tile across two virtual offsets with validated fence ordering and readback. A committed control path runs alongside it.

- Connected the Rust CLI and page runtime to an isolated D3D12 compute worker. Verified one upload, two dispatches, one final readback, and fence-gated publication against the CPU reference on a GTX 1660.

- Adopted the Mozilla Public License 2.0 for VUMA.

- Added physical-page CPU/GPU epochs, opt-in 4 KiB bitmap dirty tracking, and reproducible comparisons with the interval tracker.

- Broke the first three roadmap phases into verified milestones and open tasks.

- Fixed the D3D12 probe's initial DEFAULT buffer state and validated the explicit copy transition with the Windows debug layer.

- Documented the Windows development toolchain, application entry points, and repository layout. Added the VS Code Rust extension recommendation.

- Added the sparse CPU buffer runtime with reference, eager shadow, and lazy coherency policies.
- Added deterministic equivalence tests, CLI telemetry, and a reproducible synthetic benchmark.
- Added a Windows Forms Monitor for synthetic workload results.
- Added a standalone D3D12 compute probe with adapter capability reporting.
