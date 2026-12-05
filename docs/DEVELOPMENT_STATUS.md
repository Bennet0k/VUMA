# Development status · 2026-12-02

Phase 3 is complete for the synchronous committed-buffer workload. The Rust CLI uses an isolated D3D12 worker and checks the GPU output before the runtime advances its host epoch. Hardware compute and sparse workloads now use the generation-checked buffer registry.

The owner selected [MPL-2.0](../LICENSE). The license is recorded in source notices and Cargo metadata.

| Component | Status | Evidence |
| --- | --- | --- |
| Cargo workspace | COMPILED | Rust x64 debug and benchmark release builds |
| Address manager, physical pages, mapped access | TESTED | Unit and integration suites |
| Sparse buffer registry | TESTED | Recycled slots reject stale handles, foreign IDs are rejected, and buffer destruction releases mappings. The compute and sparse hardware commands use buffer IDs. |
| Reference, eager, and lazy models | TESTED | Reference equality, fixed-seed mixed operations, exact transfer counters |
| CLI and telemetry | TESTED | doctor, info, workload, JSON Monitor consumer |
| CPU benchmark | TESTED | 600 measured samples, each checked against reference |
| Copy epochs and dirty tracking | TESTED | Fixed-seed comparisons and targeted alias tests, 540 samples across three trackers and 180 isolated metadata samples |
| Windows Forms Monitor | TESTED | Two workload refreshes, table and chart checks, visual PNG inspection |
| Standalone D3D12 compute probe | HARDWARE_VALIDATED | GTX 1660, 4096 validated output bytes |
| D3D12 runtime attachment | HARDWARE_VALIDATED | GTX 1660, debug layer enabled, fence 1, 4,096 correct bytes, host epoch 1 → 2 |
| Unconfirmed D3D12 completion | HARDWARE_VALIDATED | An unsignaled fence on the GTX 1660 preserved the page and epochs in the Rust runtime. A new worker completed a retry on the same host page. |
| Standalone sparse D3D12 probe | HARDWARE_VALIDATED | GTX 1660, 262,144-byte reserved buffer backed by one 65,536-byte heap tile, three mapping calls, and 8,192 checked bytes |
| Rust-driven sparse pool | HARDWARE_VALIDATED | Two live buffers, two heap tiles, fences 1 and 2, four mapping operations and 16,384 checked bytes. Committed control passed. |
| DXGI budget and residency probe | HARDWARE_VALIDATED | Local and non-local budget snapshots, one controlled Evict/MakeResident cycle, and a staged copy with a zero local policy cap. Both paths verified 4,096 bytes. |
| Adaptive residency admission | HARDWARE_VALIDATED | Rust chooses after the worker reports fence 1 and current DXGI usage. Both pinned variants and the spare-capacity and staged controls verified 24,576 bytes each. |
| Bounded cross-queue execution | HARDWARE_VALIDATED | GTX 1660, copy fence 4 and compute fence 2, two 4,096-byte outputs matching CPU Reference. Rust tests check admission pressure and reject incomplete fence receipts. |
| Rust dependency graph | HARDWARE_VALIDATED | Rust generates the upload/compute/readback submission order and fence operations. The native worker validates them before submission. Unit tests cover cycles, invalid dependencies and cross-engine fence selection. |
| Reusable D3D12 queue session | HARDWARE_VALIDATED | One worker reused two sets of buffers and allocators across two batches. Copy fence 8, compute fence 4 and 16,384 verified bytes on GTX 1660 with debug validation. |
| Calibrated GPU timing and Monitor replay | HARDWARE_VALIDATED | Ten GTX 1660 captures showed no upload/compute overlap in this workload. CPU simulation and a captured hardware report both passed Monitor smoke tests. |
| Monitor capture feed | TESTED | Producer published three hardware reports by atomic replacement. A Windows Forms timer loaded the current report in follow mode. |
| Native texture copies | HARDWARE_VALIDATED | RGBA8 rectangular and mip updates and BC1 rectangular and mip updates. Expanded format, layout, and texture interop coverage remains open. |
| Compatibility adapters | PARTIAL | Native client verified the synchronous C ABI with D3D12 and CPU fallback. External runtime integration remains open. |

## Verification

- The independent graphics run used one preflight resident cap for the render target, optional sampled RGBA8 texture, and shader buffers. At 384 KiB all three draws used VUMA. At 320 KiB only the smaller draw fit and the indexed and textured draws fell back before submission. At zero cap all three fell back. In every case the 65,536-byte frames matched their baselines.
- With the resident cap fixed at 384 KiB, the GTX 1660 run calculated a temporary GPU memory peak of 320 KiB for the ordinary and textured draws and 384 KiB for the indexed draw. All three used VUMA at a 384 KiB staging cap. At 320 KiB only the indexed draw fell back before submission. All frames matched their baselines byte for byte.
- Concurrent CPU callers verified that a shared graphics pool reserves both limits together and retains an unconfirmed charge. On GTX 1660, a deliberate second reservation exhausted the staging allowance before allocation, so the independent runner drew through its original path. With that charge released, the runner used VUMA again. Both 65,536-byte frames matched the baseline.
- Graphics pool diagnostics expose a synchronized snapshot of both reservations, including charges retained after unconfirmed retirement. Per-transfer staging release and recovery of abandoned charges remain open.
- In the GTX 1660 debug-layer run, two independent graphics submissions each held 320 KiB of resident and 320 KiB of staging allowance. Separate D3D12 queues held both command lists behind unsignaled fences. At a shared cap of 640 KiB for each allowance, a third draw fell back before publishing a VUMA allocation. Retiring the first frame made capacity available while the second was still held. Both queued frames, the fallback frame, and a later VUMA frame matched the 65,536-byte baseline. Releasing staging capacity per transfer remains open.
- `./scripts/test-gpu-texture.ps1 -RequireDebugLayer` exercises two simultaneously live RGBA32F render targets with the in-repository graphics client. The test keeps both leases charged after drawing, rejects a third admission, and sees capacity return after the first target retires. It verifies all restored pixels on both targets, including their distinct untouched regions.
- The same script verifies three successive RGBA32F render-target migrations on GTX 1660. The client clears a different pixel at each handoff, compares the full 11,248-byte image, and confirms that all updates survive the final restore. A separate run leaves the second consumer fence stale and verifies that the next eviction is rejected.
- An independent graphics draw on GTX 1660 bound a VUMA-owned single-mip RGBA8 texture as an SRV. Its pixel shader loaded both texels from the seeded texture, and all 65,536 bytes matched the original frame and the restored frame. The sampled texture and shader buffers retired after their consumer fences. One RGBA8 input texture is covered. Additional formats, mip chains and a unified graphics budget remain open.
- The independent indexed draw bound a fifth VUMA-owned buffer containing nonsequential 32-bit indices. On GTX 1660, all 65,536 bytes matched the original allocation path and the restored frame, and the five buffers retired under a 320 KiB buffer cap. The target uses a separate cap. The non-indexed path and the zero-target-cap fallback passed in the same fixture.
- A follow-up independent non-indexed draw used VUMA-owned vertex storage, three shader buffers, the RGBA32F render target, and diagnostic readback. The vertex shader consumed position data and the pixel shader consumed a seeded float from one shared buffer. The GTX 1660 run matched all 65,536 baseline frame bytes and checked them again after target restoration. The four buffers shared a 256 KiB cap. The target used a separate cap, and zero target budget triggered fallback before drawing. Sampled textures and a single budget for both resource classes remain open.
- On GTX 1660, an opt-in route through an independent runtime's ordinary draw function used a 64 × 64 RGBA32F target from the VUMA DLL. All 65,536 bytes matched the original allocator path and remained intact after eviction and restoration. A zero cap caused fallback before drawing and returned the same frame. The follow-up run moved both the initial and restored-frame readbacks into VUMA's texture worker, checked 65,536 bytes on each pass and again verified the zero-cap fallback. That intermediate run used runtime-owned vertex and shader buffers.
- The native adapter test exercised an offscreen RGBA32F render target on GTX 1660 with the debug layer. A C++ client wrote a rectangle, VUMA migrated the target, and the client checked all 1,024 packed bytes after restoration. The RGBA8 and RGBA32F variants both reject invalid payload lengths and a zero cap. Integration with the independent runtime graphics path remains open.
- The Windows x64 package includes the texture worker. A native C++ client loaded the extracted DLL and exercised a texture clear, eviction, and restoration, verifying all 256 packed bytes and the three callback events. The adapter check runs offscreen.
- The native C++ client loaded the optional RGBA32F multi-cycle export from both the debug DLL and the extracted Windows x64 release DLL on GTX 1660. It verified all 1,024 bytes after each of three restores, checked the ordered callback values, and rejected zero and 33 migrations before any callback. Both single-cycle exports also passed.
- An independent runtime experiment loaded the extracted Windows x64 DLL and paired workers on GTX 1660 with the debug layer. It drew three frames with different shader inputs into one VUMA-owned RGBA32F target, migrating the target after each frame. All 196,608 output bytes matched the original allocator path, and the callback sequence was 1, 0, 2, 0, 3, 0, 4. With a zero resident cap, all three frames used the original path and matched the same baseline. The runtime changes and test harness are local experimental integration work; this result does not establish support for its normal workloads.
- An existing graphics test in the independent runtime recompiled vertex and pixel shaders, submitted a draw through the experimental VUMA hook, and passed its pixel assertions on GTX 1660 with the D3D12 debug layer. VUMA provided the render target, four draw buffers, and frame readback across one migration. The 4,096-byte frame survived restoration. This test is part of the runtime's test suite and does not establish coverage of its normal application workloads.
- A second existing runtime test checked pixel survival under eight shader variants on GTX 1660 with the debug layer. Each draw used the experimental VUMA hook for the target, four shader buffers, migration, and readback. The runtime's pixel assertions passed for all eight draws. This was an offscreen test-suite workload.
- A third existing runtime test checked pixel masks at triangle edges using VUMA-managed draw resources on GTX 1660. The runtime's pixel assertions passed and the 16,384-byte frame survived migration. The experimental hook is confined to the runtime's graphics test runner. Other rendering paths and unsupported texture shapes retain their existing allocation paths.
- Inspection of the normal resource creation path identified persistent references, address-range aliasing, placed resources and CPU texture-write tracking as integration requirements. The existing scoped callback does not yet provide a persistent resource lease for these lifetimes. The integration handoff records the required admission, synchronization and retirement checks.
- The shared-buffer worker already republishes a resident allocation with a new fence value during a live shader session. Its session-scoped lifetime and lack of an externally retained lease remain open work for normal resource creation.
- A persistent Rust buffer handle keeps the worker and pool charge across calls. On GTX 1660, a client wrote a buffer, reused it with a new fence, verified its contents, and retired it. A missing completion signal retained the pool charge. Native C handles, aliasing and normal runtime integration remain open.
- A failed persistent-buffer reuse now returns the worker's completion-fence error while retaining its charge. The GTX 1660 test verifies this failure path.
- The C adapter exposes process-local shared allocation pool and persistent buffer handles. A native client on GTX 1660 verified two fenced handoffs, pool accounting, retirement and stale-handle rejection. Aliasing and normal runtime integration remain open.
- The native client also requested reuse without signaling the consumer fence. The call failed without changing its output, and the pool retained the allocation charge after the buffer handle was closed.
- The Rust migration path reports an incomplete consumer fence during retirement as a timeout and retains the pool charge.
- Dropping the persistent Rust handle now requests retirement in the background. The GTX 1660 test verified the charge returns to zero after the consumer has signaled. Explicit retirement still reports the outcome to the caller.
- The same hardware test confirmed that dropping the handle without a consumer signal ends the background worker and retains the charge.
- Persistent buffer creation validates resource names and payload size before copying inputs or starting the background thread. Thread startup failures return an I/O error.
- The native header documents that a busy buffer handle can be closed again and that clients must close their buffers and finish adapter calls before unloading the DLL.
- The native D3D12 client verified that closing an active buffer without the consumer signal returns a hardware error, invalidates the handle and keeps its pool charge.
- The native client checked admission with a full 64 KiB pool on GTX 1660. A second persistent buffer request was denied with both output values unchanged, and the first buffer remained usable and retired normally.
- The client repeated that check with distinct resource and fence names. After the first buffer retired, the previously denied request succeeded and the client verified its contents before retirement.
- The Windows x64 release archive passed its extraction, checksum and hardware suite on GTX 1660 with the debug layer. The native client loaded the extracted DLL and worker and verified persistent buffer reuse, retirement and retained accounting after a missing consumer fence.
- On GTX 1660 with the debug layer, a separate client copied the restored VUMA-owned frame into a two-buffer DXGI composition swap chain and verified all 2,812 back-buffer bytes. The client owns the swap chain and its diagnostic readback. The opt-in Present check exits from inside DXGI on this host with code 2173. Window-based and composition attempts both failed. Screen presentation remains unverified.
- A separate graphics test process imported the shared target and used vertex and pixel shaders to draw a patterned rectangle. With the D3D12 debug layer on GTX 1660, VUMA preserved all 2,812 packed bytes across eviction and restoration, including the 55 shader-written pixels. The draw client used no GPU upload, vertex, or readback buffers. This is an offscreen fixture.
- A separate D3D12 process used a VUMA-owned RGBA8 texture as a render target and cleared a 55-pixel rectangle. VUMA restored the texture and verified all 2,812 packed bytes on GTX 1660 with the debug layer. The test covers a render-target clear. Swap-chain presentation remains open.
- A separate client process updated a 55-pixel rectangle in a VUMA-owned shared texture. On GTX 1660 with the debug layer, VUMA snapshotted completed writes before eviction and verified all 2,812 packed bytes after restoration, including pixels outside the rectangle. The snapshot adds an extra GPU readback, whose cost is unmeasured.
- The texture suite on GTX 1660 with the debug layer also verifies eviction and restoration of a shared immutable RGBA8 texture. VUMA rechecks all 2,812 packed bytes before signaling the second handoff. The first handoff without a consumer signal is rejected before eviction. Migration for graphics render targets and presentation remain open.
- The texture hardware suite verifies a single 37 × 19 RGBA8 texture allocated and seeded by VUMA. A separate GPU process imports the shared texture, reads the 2,812 packed bytes and signals completion. The test also checks budget denial, missing completion fencing, and closed handles after retirement. The client owns the diagnostic readback in this fixture. Broader texture migration and presentation remain open.
- A follow-up independent runtime test alternated two distinct compute pipelines on one GPU queue using the extracted Windows x64 DLL and worker. Six dispatches matched 7,168 bytes of original-path outputs and checked 20,480 previously produced bytes when returning to earlier groups. The session used a 192 KiB cap and all exported buffers became unavailable after retirement. The test covers a bounded compute workload on GTX 1660.
- The extracted Windows x64 release passed manifest checks and D3D12 package tests on GTX 1660 with the debug layer. A separate independent compute run loaded the extracted DLL and used the extracted shared worker. Six requests on one queue retained both baseline results, verified 20,480 previously produced bytes after returning to earlier groups, and confirmed buffer retirement. AMD and Intel hardware were not tested.
- In a separate independent runtime experiment, the loader resolved the grouped residency and shared readback exports from the ABI 1 DLL at runtime. On GTX 1660, a single queue served six dispatches across six allocations under a 192 KiB cap. Before dispatches that returned to a previously used group, readback matched 20,480 previously produced bytes. Both outputs matched the original allocation path across 7,680 bytes. All exported buffers became unavailable after retirement. The test uses two configurations of one shader and the adapter DLL from a local debug build.
- A native C++ client dispatched shaders through two grouped callbacks and verified 16,384 output bytes using the VUMA DLL readback export. It checked output preservation on invalid offsets and reused one GPU queue. The client allocated no GPU readback buffer for this grouped path.
- The native adapter exposes grouped shader residency as an optional ABI 1 export. A C++ client verified two group callbacks and four fence handoffs, rejected an unknown mask, and rejected a valid group when the cap allowed only one buffer.
- One independent compute session on GTX 1660 alternated two configurations of the same shader, using six shared allocations with only three resident at once under a 192 KiB cap. Six dispatches reused one queue. The scheduler confirmed 12 evictions, and the client checked 20,480 restored output bytes against prior results. Both outputs matched their original allocation path across 7,680 bytes total. Every shared resource name was closed on retirement. Broader runtime coverage across different pipelines and physical AMD and Intel testing remain open.
- VUMA can return the contents of a fenced shared range without requiring the runtime to supply expected bytes or allocate its own readback resource. In an isolated integration on GTX 1660, an opt-in route through the runtime compute entry point matched all 6,400 baseline bytes and checked 1,792 padding bytes with a 192 KiB cap. A 64 KiB cap denied the group before dispatch and the original allocator returned the matching result. The opt-in route also passed a 12-dispatch session on one queue under the same 192 KiB cap. Its queue fence reached 24. Pressure twice evicted the output allocation. Across the session the 6,400-byte result stayed equal to the original path and all 1,792 padding bytes per dispatch remained zero. Every named resource was closed after retirement. The updated route also passed the 64 KiB pre-dispatch fallback. This evidence covers repeated execution of one deterministic compute workload. Mixed workloads and AMD/Intel hardware are still open.
- A grouped D3D12 residency test requests three overlapping groups under a two-buffer cap. The test checks handoff order, protects requested resident buffers, checks restored bytes, and rejects oversized and duplicate groups. In a separate independent compute experiment on GTX 1660, VUMA handed three buffers to each of two dispatches under a 192 KiB cap. A fourth allocation forced the output out of local residency, and all 8,192 bytes matched before the second dispatch. This is a bounded integration experiment. The normal runtime path and physical AMD and Intel validation are still open.
- The CPU-only C bridge fixture passed all six mock scenarios with MSVC x64 in C11 mode and warnings treated as errors. D3D12 hardware and external runtime runs are separate.
- The hardware suite can require a matching physical DXGI vendor and exports each check duration to CSV. A mocked PowerShell contract exercises wrong, unsupported, missing and duplicate adapters, probe failure, child failure and artifact reporting. No additional physical GPU has been validated by this change.

- A native C++ caller loaded the VUMA DLL and drove the live shader-capable residency API on its calling thread. The adapter test checked four fenced handoffs across two buffers under a 64 KiB cap and verified budget denial and invalid-slot handling. Actual shader execution is covered by the separate persistent-client fixture.
- One external D3D12 test client kept the same queue and pipeline across the full 68-request shader workload. The queue fence advanced to 68, and VUMA verified every 4 KiB input and output, 557,056 bytes total, while enforcing the 64 KiB shared residency cap. The external client retained its device, queue and pipeline but did not allocate D3D12 buffers. VUMA's verification worker owned the diagnostic readback memory.
- A live D3D12 workload supplied 68 shader requests after checking each previous result. VUMA kept two allocations open across 67 evictions under a 64 KiB cap and verified 278,528 output bytes against the CPU reference. The live session exits when the source ends and stops its workers after 45 seconds without shared progress.
- A separate D3D12 client ran 12 compute dispatches on two VUMA-owned UAV buffers under a 64 KiB cap. Four evictions preserved the latest shader writes. The client verified 24,576 output bytes against the CPU reference across six handoffs.
- A copy-writable GPU workload submitted 12 updates to three buffers under a 128 KiB residency cap. VUMA captured completed writes before eviction and checked the same bytes after restoring each requested slot. The test verifies both the previous and replacement payload on each GPU handoff. Continuously running workloads remain open.
- With a 131,072-byte cap, VUMA kept two 64 KiB shared allocations resident and handled seven requests for three slots. It evicted the least-recently-used slot on each of three pressured requests and verified 28,672 bytes across GPU handoffs on GTX 1660 with the debug layer. The scheduler uses an application cap and the workers separately check DXGI headroom. It supports a bounded sequence of read-only payloads.
- With a 65,536-byte cap, the two-buffer scheduler served five alternating GPU handoffs and preserved both payloads through three restorations. It verified 20,480 bytes across consumer handoffs on GTX 1660 with the debug layer. A subsequent three-buffer run served eight requests, including two repeat accesses that stayed resident, and verified 32,768 bytes across handoffs. The scheduler supports up to eight read-only buffers and a bounded request sequence.
- A pooled shared buffer also retired directly from its evicted state. The GPU test verified that the pool charge stayed at zero and the resource could no longer be opened by name.
- The shared GPU test exercised two distinct allocations with overlapping eviction windows and verified 8,192 bytes on restoration. A single 65,536-byte pool cap blocked admission of the second buffer while the first was resident. The cap was reused after eviction, charged again at restoration, and returned to zero after both retirements. Automatic victim selection across shared workers remains open.
- On GTX 1660 with the D3D12 debug layer, VUMA ran two cycles without recreating the shared buffer. It verified 8,192 bytes across both restores and an independent GPU process verified another 8,192 bytes across the two eviction windows. Coordinating simultaneous eviction across multiple shared buffers remains open.
- VUMA evicted a shared allocation on GTX 1660 after the first consumer signal. An independent allocation completed and verified 4,096 bytes while it was evicted. VUMA restored and verified the original 4,096 bytes before the next handoff. A missing first consumer signal prevented eviction.

- On GTX 1660, one readback verified all 8,192 bytes of the external compute allocation, including output and padding. The shared-buffer test also verified 98,304 bytes in one read, a 9,602-byte interior range, and rejection of an out-of-bounds read.

- A follow-up external compute test used VUMA to initialize all three shader-bound buffers and read the output after the external queue signaled completion. VUMA checked 8,192 bytes on GTX 1660, including 6,400 output bytes and 1,792 untouched padding bytes. The external dispatch path skipped its ordinary upload and readback allocations. It still created its own command and descriptor objects.

- VUMA allocated all three shader-bound buffers for an existing external compute test on GTX 1660 under a single 192 KiB cap. The test matched all 6,400 output bytes, signaled all three retirement fences, and returned the pool charge to zero. The external runtime still owned upload and readback allocations.

- An existing compute test in a separately built Windows runtime ran on GTX 1660 with its shader-writable memory allocated by VUMA. All 6,400 output bytes matched the original allocator run. The runtime submitted its own work and signaled retirement. Other allocations in that workload still used the runtime allocator.

- A native C++ client loaded the shared allocation export from the VUMA DLL, verified 4,096 bytes using D3D12, and exercised budget denial and a missing consumer signal.

- The shared pool test on GTX 1660 confirmed that a consumer error after its final signal returns the 64 KiB charge. With the signal missing, the pool still retained the charge.

- A 128 KiB shared allocation pool admitted two live 64 KiB allocations on GTX 1660 and rejected a third until one was confirmed retired. A deliberately unconfirmed retirement kept its 64 KiB charge. Three completed transfers verified 4,096 bytes each.

- VUMA initialized and verified a 96 KiB shared buffer that occupied 128 KiB on GTX 1660. The smaller 64 KiB cap rejected it. A consumer verified both end windows, patched the last one, and signaled retirement.

- A separately built runtime read all 4,096 bytes of a VUMA-owned shared buffer on GTX 1660, then submitted the consumer fence signal on its own D3D12 queue. VUMA observed the signal and confirmed retirement. All four tests in the local allocator suite passed.

- On GTX 1660, VUMA rejected a retirement without a consumer signal, then confirmed a separate retirement after an external worker completed and verified its GPU write and signaled the consumer fence.

- A separately built Windows runtime imported a VUMA-owned buffer, queued a GPU wait on VUMA's producer fence, and verified all 4,096 bytes using its own D3D12 queue on GTX 1660. The runtime released its imported references before VUMA retired the allocation. Reopening the handoff failed, and all four tests in the local allocator suite passed.

- VUMA allocated and retired a shared 4 KiB buffer on GTX 1660. The allocation occupied 65,536 bytes, another process verified the initial payload, a zero cap denied allocation, and reopening the handoff after release failed as expected.

- One session patched three windows of a single 12 KiB shared allocation on GTX 1660. It wrote 144 bytes in total, and the owner verified all 36,864 bytes across the three handoffs.

- On GTX 1660, VUMA wrote 48 bytes in the middle 4 KiB of a 12 KiB shared buffer. The owner checked all 12,288 bytes after the handoff. A window extending beyond the allocation was rejected.

- Reusing the shared worker's copy queue and staging buffers brought the median of 20 warm 48-byte patches to 0.88 ms on GTX 1660 with the debug layer. The same run measured 297.25 ms for 20 fresh workers and 256.34 ms to open the reusable session. The earlier device-only reuse run measured a 23.57 ms warm median. Both modes verify the whole buffer before and after each write. [Raw samples](benchmarks/shared-copy-cache.csv)

- On GTX 1660 with the debug layer, 20 partial writes using fresh workers had a 298.80 ms median wall time. Twenty writes using an open shared worker had a 23.57 ms median. Opening that session took 228.98 ms once. Both modes copied 48 bytes and verified the whole buffer before and after the write. [Raw samples](benchmarks/shared-worker-reuse.csv)

- On GTX 1660 with the debug layer, 20 full and 20 partial one-shot writes had median wall times of 301.75 ms and 298.62 ms. Both performed two full 4 KiB readbacks and started a fresh worker per call. The partial path wrote 48 bytes instead of 4,096. This run measures the whole call and does not establish a speedup. [Raw samples](benchmarks/shared-write-baseline.csv)

- The shared-buffer patch copied 48 bytes in two ranges on GTX 1660, then verified the entire 4 KiB buffer. The independent owner and a local external-runtime allocator test both confirmed that untouched bytes stayed intact. The before/after GPU readbacks still cover the whole buffer.

- A separately built external Windows runtime allocated a shared 4 KiB buffer through its own allocation path, uploaded data on its queue, and read the replacement back from that same allocation after the VUMA return fence. All three tests in the local allocator suite passed. The external test source stays in its own local checkout. The repository's independent owner test also verifies that a new reader cannot reopen the handed-off fence after the owner has exited.

- An independent D3D12 owner verified a guarded 4 KiB writeback on GTX 1660. The return fence confirmed when the owner could reuse the allocation. A stale input left the original bytes intact and a repeated write to a completed handoff was rejected.

- A separate D3D12 owner process shared one 4 KiB buffer and its producer fence. On GTX 1660, VUMA verified two payloads, 8,192 bytes total, and rejected an unsignaled producer target before copying. The owner read the same allocation after each handoff and confirmed its contents on return.

- A native client loaded the optional ABI 1 residency export, verified four ordered requests including a staged transfer and a restoration, and checked that a missing worker or invalid late request preserved every receipt. The extracted Windows package includes the residency worker.

- A live paired session selected three requests using previous verified steps and current budget samples. GTX 1660 with the debug layer verified 16,384 bytes, including one restored payload. A separate run returned the caller's cancellation after one verified step. A simulated corrupt first readback prevented the second callback.

- An eight-request paired session used one live DXGI budget for two buffers. It verified 45,056 bytes across eleven completed transfers on GTX 1660 with the debug layer, including three evictions, three restorations, and a staged request that preserved the previously stored data.

- The caller-driven D3D12 residency test used eight distinct requests, verified 40,960 bytes across ten completed transfers, and exercised two evictions and two restorations. A separate one-request session verified clean shutdown. Both passed on GTX 1660 with the debug layer.

- The first stable compatibility policy defines the proposed Windows x64 C interface, package pairing, output preservation, handle lifetime, and rules for ABI changes. The current release remains alpha.

- The registered DXGI budget event signaled once during a five-step residency run. Four waits timed out and used fresh direct queries. The session verified 28,672 bytes and completed both eviction and restoration cycles.

- A mixed residency session pinned an RGBA8 texture while a byte buffer was evicted and restored using live budget data. The staged control retained both allocations. Each path verified 14,532 bytes through three fences on GTX 1660.

- A six-slot shared pool backed four live buffers on GTX 1660. The three-stage workload verified 73,728 bytes with ten mapping calls. The committed control verified the same bytes with zero mapping calls. Replacing and rewriting selected tiles preserved adjacent tiles in their buffers.

- A Rust-driven live sparse session chose later tile offsets from verified outputs, overwrote one retained tile without remapping, preserved slot ownership across reordered requests, and verified 32,768 bytes on GTX 1660. The reserved path used six mapping calls; the committed control used zero. A missing stage fence prevented publication, and a fresh worker completed the retry.

- A persistent dirty-copy session seeded one native buffer, applied three patches totaling 160 bytes, and verified 12,288 bytes across three readbacks on GTX 1660. The unsignaled second-patch test preserved pending epoch state and succeeded after reseeding a new worker from the last verified bytes.

- `scripts/test-gpu-dirty-copy.ps1 -RequireDebugLayer` checked two patch paths on GTX 1660. The exact tracker submitted two 64-byte copies and the interval submitted a 4,096-byte copy. Both verified the full 4,096-byte readback. A missing patch fence left the destination epoch and counters unchanged before retry.

- Adaptive admission used the live DXGI snapshot with two existing local buffers. Both victim choices, direct admission, and staged admission passed on GTX 1660 with debug validation.

- A fixed-seed test exercised 4,096 reserve and release operations with mixed sizes and alignments. It checked live interval separation and reclaimed the entire address space after releasing the remaining handles.

- DXGI enumerated the GTX 1660 at ordinal 0, vendor ID 0x10DE and device ID 0x2184. All seven hardware checks passed with explicit selection of ordinal 0. An absent ordinal returned an error.

- A common-start fence experiment verified 40 wide GPU runs on GTX 1660 across two job sizes and both launch modes. Estimated compute/upload overlap was zero in each sample. [Method and samples](BENCHMARKING.md#common-start-fence-experiment)

- The native C ABI exercised three queued batches and rejected a closed handle. A separate run interrupted the second worker receipt, preserved both caller outputs, and verified the next request in a new generation.

- The BC1 test verified 240 readback bytes on GTX 1660 with the D3D12 debug layer. It copied a 20 × 12 texture, replaced four blocks in an aligned 8 × 8 rectangle, and preserved the other eleven blocks and guest row padding. The guest pitch was 64 bytes and D3D12 reported 256 bytes. The five-level BC1 chain verified 400 readback bytes on the same GPU. Updating the final 1 × 1 level changed one eight-byte block and preserved all other levels and guest row padding. Partial edge updates and sampling remain open.
- The RGBA8 mip test verified 7,272 bytes on GTX 1660. It replaced level 2 of a four-level chain, checked the other levels byte for byte, and preserved guest row padding. D3D12 reported copy offsets 0, 5,120, 7,680, and 8,704 bytes.

- The Windows x64 package uses a statically linked C runtime. The manifest lists direct imports for each binary. All hashes and both CLI and adapter smoke tests passed after extraction.

- Monitor imported a ten-batch GPU session from GTX 1660 with debug validation, selected the first and newest batches during smoke testing, and displayed cumulative fences 40 and 20 for the final batch.

- The native adapter client verified that the entire caller buffer survives an unsignaled GPU fence, then recovered through CPU Reference. Rust tests also cover an invalid UTF-8 worker path and the CPU ABI with unused paths.

- Twenty fresh and twenty pooled two-job requests passed byte comparisons on GTX 1660. Median end-to-end host time was 308.628 ms including worker startup and shutdown, and 0.962 ms for checkout from an already warmed worker. [Method and samples](BENCHMARKING.md#queue-session-reuse)

- Monitor checked four sparse stage receipts, each with a completed fence. It replayed a reserved capture and its committed control. The CPU, queue, and DXGI views passed their smoke tests.
- The first GitHub Actions run passed on Windows Server 2025 and Ubuntu 24.04. It ran the workspace formatting, check, tests, Clippy, and Rustdoc steps. [GitHub Actions result](https://github.com/Bennet0k/VUMA/actions/runs/46857020634)

- The queue pool admitted 33 separate leases on GTX 1660. The first 32 continued one native fence sequence. The next lease received a fresh worker generation with copy fence 4 and compute fence 2. All 270,336 bytes matched CPU Reference.

- All 21 entries passed in a three-pass run of the seven-check hardware suite on GTX 1660 with the debug layer and sparse resources required.
- The standalone probe also passed separately on the Microsoft Basic Render Driver via WARP. The software run checked 4,096 bytes with the D3D12 debug layer.

- CPU tests verified 128 reuses of a released virtual range, alignment-aware splitting, coalescing, and rejection of the old allocation handle at a reused address.

- Monitor replayed a real DXGI capture, checked five table rows and both usage series, and displayed the audited fence and eviction results. Queue follow and simulation smoke tests passed after the change.

- `scripts/test-gpu-texture.ps1 -RequireDebugLayer` passed on GTX 1660. The runtime round-tripped and patched a 37 × 19 RGBA8 texture, verified 5,624 readback bytes, and preserved guest row padding. The guest pitch was 160 bytes and D3D12 reported a copy pitch of 256 bytes.

- The interactive queue session verified three independently supplied batches on GTX 1660. The host used each verified output in the next request. Copy fence 12, compute fence 6, and 24,576 bytes passed validation. A worker that exited before its second receipt was discarded, and the same Rust queue started a replacement.

- Monitor smoke tests passed for simulation, file replay, and live capture history. The history test kept a selected capture during a new arrival and returned to the newest report on request.

- `scripts/test-gpu-queues.ps1 -RequireDebugLayer -OverlapReport target/queue-wide.csv` checked 15 wide-batch samples at three sizes on GTX 1660. The estimated interval intersection was zero in every sample. [Wide overlap data](benchmarks/queue-overlap-wide.csv)

- In the five-step DXGI residency session, Rust chose local or staged placement after each new observation and sent the choice to the waiting worker. The run checked 28,672 bytes, including data verified immediately after each of two restorations.

- The sparse session passed four fence-ordered stages on GTX 1660 with the debug layer. The two-tile heap backed three live buffers and verified 32,768 bytes. The forced committed control verified the same bytes.

- `scripts/package-windows.ps1 -RequireDebugLayer` passed on GTX 1660. The archive was extracted, the manifest hashes matched, and the packaged CLI and adapter verified 4,096 hardware bytes each.

- `scripts/test-gpu-queues.ps1 -RequireDebugLayer -Stress` checked a 32-batch session on GTX 1660. It verified 262,144 bytes with copy fence 128 and compute fence 64.

- `scripts/test-hardware-suite.ps1 -Passes 3 -RequireSparse` runs the Rust GPU workload and timeout retry, sparse pool and committed control, both residency checks, queue execution and reuse, native adapter, and RGBA8 copy. Its logs and JSON report stay local.

- Documented the verified Windows toolchain, main CLI entry point, and repository layout in [Development setup](DEVELOPMENT_SETUP.md).

- `scripts/build.ps1` built the Cargo workspace.
- `scripts/test.ps1` checked formatting, Cargo check, the Rust tests, Clippy with warnings denied, and Rustdoc. The ignored profiling test was executed separately in release mode during Phase 2.
- `scripts/run-monitor.ps1 -SmokeTest -Screenshot target/monitor.png` verified chart data, table values, and repeat refresh.
- `scripts/benchmark.ps1 -Raw` produced 200 observations per backend after 20 warm-ups per backend.
- `scripts/test-gpu.ps1` built HLSL with DXC and the probe with MSVC, then validated GPU results. With Windows Graphics Tools installed, the first debug-layer run flagged the DEFAULT buffer's initial state. The probe now starts that buffer in COMMON, explicitly transitions it to COPY_DEST, and passes debug-layer validation.
- `scripts/test-gpu-runtime.ps1 -RequireDebugLayer` ran an opt-in hardware integration test. The forced timeout left bytes, epochs, and simulated counters unchanged. A retry through a new worker succeeded on the same runtime page. The script also verified the CLI path with one 4,096-byte hardware upload and one 4,096-byte hardware readback.
- `scripts/test-gpu-sparse.ps1 -RequireDebugLayer -RequireSparse` verified two transfers with a committed buffer and then with a reserved buffer. Physical tile 0 was first mapped at virtual tile 1, then unmapped and safely reused at virtual tile 3 after fence 1. Both readbacks matched, and fence 2 completed with no debug warnings or errors.
- `scripts/test-gpu-sparse-runtime.ps1 -RequireDebugLayer -RequireSparse` verified the Rust-driven shared heap and forced committed comparison.
- `scripts/test-gpu-residency.ps1 -RequireDebugLayer` exercised D3D12 eviction and restoration after the first fence, then verified the staged copy when an artificial policy cap disallowed local allocation.
- `scripts/test-gpu-adaptive.ps1 -RequireDebugLayer` tested both victim indices under a two-buffer soft cap. The pinned buffer retained its data and the evicted buffer was restored and checked.
- `scripts/test-gpu-queues.ps1 -RequireDebugLayer` verified two independent buffers using D3D12 copy and compute queues, native queue waits and both final fence values.
- `scripts/test-gpu-queues.ps1 -RequireDebugLayer -ReportPath target/queues.json` captured GPU timestamps. `scripts/run-monitor.ps1 -QueueReport target/queues.json -SmokeTest` exercised hardware replay. [Ten raw overlap observations](benchmarks/queue-overlap.csv)

During development, Clippy flagged alignment syntax and a deprecated atomic method. Both were corrected. The Monitor smoke test initially hit an ambiguous Windows Forms font constructor. Explicit argument types fixed the failure. The captured dashboard was inspected after forcing visible layout for screenshot capture.

## Boundaries and next checkpoint

Tracked placement now reclaims completed queued ranges using the fence
value it already reads. The native example relies on this behavior when it
requests its second buffer. Hardware verification remains deferred.

The reusable buffer arena collects queued ranges in one fence query.
A CPU test checks that unqueued and pending ranges stay live even when
other ranges return to the allocator. GPU verification remains deferred.

VUMA can assign and bind a monotonic completion fence value to each tracked
buffer. The runtime still queues the signal after the buffer's GPU work.
The native example requests both values from the adapter. GPU verification
remains deferred.

The native example includes a reusable-buffer mode with two placements
at the same offset, distinct tokens and a readback for each submission.
The executable builds on Windows x64. GPU execution remains deferred.

Incremental placement queries use the heap owner's existing D3D12 device.
Offsets and budget remain managed in Rust. GPU verification remains open.

The Rust D3D12 backend can reserve a buffer heap upfront and assign offsets
as allocation requests arrive. The C adapter exposes open and placement
calls and uses the existing heap close operations. A separate Rust arena
mode can reclaim individual ranges using a monotonic consumer fence and
generation-checked allocations. The C adapter offers matching tracked
placement and release calls. Native adoption and GPU verification remain open.

Packed admission checks a logical size lower bound against the request cap
and current pool headroom before starting the placement worker. The final
reservation still checks the live cap. A D3D12 out-of-memory result during
heap creation returns a budget denial before publication.

The native example retries an unsupported mixed request with separate VUMA
heaps for its buffer and texture. It uses one pool for both and retires a
partially admitted group before considering the direct allocation fallback.
Hardware execution remains to be verified.

The automatic placement API accepts buffer-only groups and uses a
buffer-only heap for them. Hardware execution remains to be verified.

The automatic placement API uses a non-render-target texture heap for
texture-only groups. Mixed groups still require Tier 2. Hardware execution
on Tier 1 remains to be verified.

The standalone mixed-heap example now includes a pixel-by-pixel
readback check for both VUMA and direct allocation. The Windows build
passes. The GPU run is deferred.

The shared pool exposes a single snapshot of cap, outstanding charges and
available bytes. Availability is zero when charges exceed the cap, and
the native example reports the snapshot after retirement.

The worker that owns a persistent heap now checks its consumer fence in
response to the adapter's retryable close probe. The probe does not launch a
second worker. Hardware verification remains open.

The shared allocation pool accepts live changes to its cap via Rust and C.
Cap changes and reservations are serialized. Existing charges stay valid,
including when they exceed the new cap. The CPU test checks that admission
resumes after retirement frees enough capacity.

The standalone mixed-heap example can select ordinary D3D12 allocations
after a pre-publication unsupported or budget denial. Both paths use the
same transfer code. Hardware acceptance and adoption by the external
runtime remain open.

The C adapter offers a retryable heap close for a pending fence. It keeps
the owner alive and charged until the fence can be confirmed. Hardware
verification of this shutdown path remains open.

Packed mixed heaps accept buffers from 1 byte to 64 MiB. The budget and
offsets use the driver's allocation size and alignment. The example uses
a 1 KiB placed upload source. Hardware validation of small buffers remains open.

Packed mixed-heap requests through the C adapter now query sizes and alignments
in one paired worker process, then open the heap in the allocation worker.
Per-resource compatibility queries remain available. No timing comparison
has been collected for the batched path.

The mixed-heap adapter distinguishes unsupported configurations from
budget denials and other failures. Both admission statuses precede
publication. The native worker reports an unsupported Tier 2 request
before creating any named objects.

The mixed-heap worker now waits briefly for the last queued GPU signal
when closing a lease. An exact signal releases the budget. A timeout or
unexpected fence value keeps the charge. Hardware verification remains open.

Physical D3D12 workers can select the adapter by the device LUID supplied
by their parent process. The worker build covers the selection code.
Matching a live runtime device on a multi-adapter system remains to be verified.

The Rust mixed-heap API can now assign offsets using the driver's size and
alignment for each resource. This packing path places buffers first and
textures second, preserves order within each group, and charges the aligned
heap size. The C adapter can return these offsets when it opens a persistent
heap. The standalone native example uses both offsets across two GPU
submissions. Full runtime adoption and hardware verification remain open.

The C adapter offers a persistent mixed-heap lease for a runtime that keeps
buffers and single-mip RGBA8 textures alive across submissions. Its close
operation shares the existing consumer-fence retirement path. Runtime
adoption and hardware verification remain open.

The cross-process overlap probe verifies a shared producer fence before reading and signals completion after verified readback. The owner checks that signal before releasing the heap handle.
The producer sizes the heap from D3D12 allocation information, and the importing process checks alignment and heap capacity before placing its buffer.

The Rust `plan_placed_buffer_heap` API queries the paired shared worker for each buffer's allocation size and alignment. The GTX 1660 test admitted two overlapping 128 KiB buffers under a 192 KiB cap and rejected a smaller cap and an unaligned offset before allocating a heap. Runtime ownership of the planned heap remains open.
The sparse suite passes the planned byte count to the overlap producer, which validates it against its own device before allocating the heap. The consumer verifies the shared bytes and signals completion from a separate process.
The same suite verifies that a Rust pool can allocate the named heap through the VUMA worker and transfer it to a separate client for placement and readback. A confirmed fence releases the charge. Closing without that fence retains the charge. This scoped heap lease still needs normal runtime integration.
The native adapter client also verified the optional C heap export on GTX 1660. It rejected a cap one byte below the plan, opened the heap under the exact cap, placed both overlapping buffers, and confirmed retirement returned pool usage to zero.
The Rust `PersistentPlacedHeap` now keeps the named heap available after creation returns. The GTX 1660 test imported it in a separate process, verified overlapping buffer contents, and observed pool usage return to zero only after retirement. An unsignaled close retained the charge.
The native adapter now exposes open and close for persistent heaps. The C++ client on GTX 1660 placed two overlapping buffers after open returned, confirmed the pool stayed busy while the heap was live, retired it, and verified stale-handle rejection.
The native client also wrote and read back the overlapping 64 KiB in two fence-ordered GPU submissions after opening the persistent heap. It released the writing resource before the read and verified every byte before signaling retirement.
The driver-backed placed-buffer planner accepts widths up to 64 MiB. The hardware probe verifies a 64 MiB placement under an exact cap. The Rust pool can allocate a shared Tier 2 heap from a buffer and single-mip RGBA8 texture placement plan. It uses the existing consumer fence to confirm retirement and reclaim budget. An optional C export exposes this lease to the runtime within a callback. The runtime still needs to place both resource types in the same heap. Mixed heap execution on hardware is deferred to the validation campaign.
The native client also allocated a 64 MiB heap under an exact pool cap on GTX 1660. It verified all 64 KiB of the overlapping tail after releasing the writing buffer, then confirmed that closing the heap returned pool usage to zero.
An independent runtime test imported a persistent VUMA heap and called the runtime's normal D3D12 placed-resource entry point at offsets 0 and 64 KiB. Both returned resource descriptions matched direct driver placement, and retirement returned the pool usage to zero on GTX 1660. The test explicitly supplied the VUMA heap. The runtime's normal heap allocation policy remains open.

The CPU reference test maps one physical page into two buffer handles at different offsets. It verifies that destroying one handle preserves the data and access permissions of the other, and that the page can be freed after the last mapping is removed. D3D12 alias lifetime integration remains open.

The D3D12 sparse probe suite checks two partially overlapping placed buffers in a 192 KiB shared heap on GTX 1660 with the debug layer. The producer writes 64 KiB, waits for GPU completion, releases the first buffer, and exports the named heap. A separate process imports that heap, places a buffer at the overlapping offset, and verifies all shared bytes on its own queue. The test uses the [D3D12 advanced aliasing model](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createplacedresource#advanced-model). Integrating heap lifetime and placement into normal runtime allocation remains open.

The Rust sparse path covers the fixed synchronous two-allocation workload. Residency and adaptive admission are verified in bounded workloads. Persistent migration and cross-vendor validation remain open. See the [benchmark report](BENCHMARKING.md) and [known limitations](KNOWN_LIMITATIONS.md).
- An independent compute test reused three persistent VUMA shader buffers across two submissions on GTX 1660. Each submission matched the 8,192-byte reference output, and confirmed retirement returned pool usage to zero. The test passed with the shared worker extracted from the Windows x64 archive and the D3D12 debug layer required. The local integration used the Rust lease API.
- A follow-up local test opened, reused and closed the same three buffers through the C interface of the extracted Windows x64 DLL. Both submissions matched the 8,192-byte reference output and pool usage returned to zero after all handles closed. The test used the paired worker with the D3D12 debug layer required on GTX 1660.
- A second run moved output readback to the same DLL's C interface. Both outputs matched the reference, including the complete 8,192-byte readback range after buffer reuse.
