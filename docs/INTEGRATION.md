# Integration

The Windows x64 proof of concept exposes a versioned C ABI for one caller-owned 4,096-byte buffer. The public header declares the entry points, status codes, and pointer contract. [C header](../crates/vuma-adapter/include/vuma_adapter.h) · [Compatibility policy](COMPATIBILITY.md#compatibility-policy-for-the-first-stable-release)

The caller checks the ABI version, then selects the CPU reference path or the D3D12 path. D3D12 mode takes explicit UTF-8 paths to the worker and shader. The debug-required mode also checks that the debug layer was enabled. The adapter waits for the worker and checks the GPU result against the CPU reference before modifying the caller's bytes. On error, the caller can retry with the reference mode using the original input.

```powershell
.\scripts\test-gpu-adapter.ps1 -RequireDebugLayer
```

The standalone native client dynamically loads the Rust DLL. The test checks an invalid length, recovery from a missing worker and an unsignaled GPU fence, and successful hardware output.

The ABI uses synchronous requests. Caller-owned D3D12 resources and integration with external runtimes remain open. [Adapter RFC](RFC/0008-compatibility-adapters.md)


## Rust queue sessions

Use `vuma_d3d12::queues::SessionPool` to hold one native worker for an executable and shader pair. Each lease accepts two 4,096-byte buffers per request and returns once both fences complete. A second checkout receives backpressure until the current lease is dropped. Fence values are scoped to the pool-local worker generation returned by the lease. The next checkout after batch 32 opens a fresh generation. Call `shutdown` when the pool is idle to close the worker and check its exit status.

```powershell
.\scripts\test-gpu-queues.ps1 -RequireDebugLayer -Stress
```


## Caller-driven residency

Rust callers can use `vuma_d3d12::residency::run_requests` with 1 to 32 ordered requests. Each request supplies a 4 KiB payload and a local allocation limit. The worker queries DXGI before each request. VUMA uses the latest budget and the request limit to choose local or staged memory. It verifies all readback bytes, including data restored after eviction, before returning the session report. Use the same residency worker for all requests in the call. The worker owns its local buffer, and the limit applies only to its placement decisions.

For two buffer streams, use `vuma_d3d12::residency::run_pair`. Requests identify slot 0 or 1. Each request carries a shared local allocation limit, and VUMA may evict the other slot after its last transfer completes. On restoration, VUMA verifies the slot's previous local data before writing the new payload. A staged request completes via temporary memory and leaves any previously stored local payload intact. The report identifies the affected slot and the evictions and restorations at each step.

Use `vuma_d3d12::residency::run_pair_live` when the next payload depends on the current DXGI budget or earlier results. Supply a request count and a callback. It receives the latest budget and only verified earlier steps. It runs on the exchange thread within the worker timeout. Returning an error ends the session at a request boundary and preserves that error for the caller.

## Native residency requests

Native clients can resolve the optional ABI 1 export `vuma_adapter_residency_pair` from the DLL. Supply the packaged residency worker and up to 32 ordered request records. Each record selects slot 0 or 1 and carries 4 KiB of input and a shared local allocation limit. The input array stays read-only. Receipts include the latest observed local budget and usage, placement, evicted slot mask, and completed fence. VUMA writes them only after the entire call passes verification. The worker owns both GPU buffers for the duration of the call.

## Caller-owned D3D12 buffers

Use `vuma_d3d12::shared::verify_shared_buffer` with the native shared-read worker and a named resource and fence on the same adapter. The caller creates and owns both objects. Hand off a 4 KiB buffer in COMMON state and advance the owner fence after the writes complete. Keep the handles alive and suspend other use until the verified readback returns. The reader waits up to 250 ms for the owner fence before submitting any copy. A successful read returns the resource to COMMON and checks its contents against the expected bytes. Treat any failure after reader submission as unconfirmed completion.

Use `vuma_d3d12::shared::replace_shared_buffer` to write the same shared resource. Supply the expected old contents, replacement bytes, and a distinct return fence. Its value must be below the owner handoff value. The worker rejects stale contents without writing or signaling. It signals the return fence to the handoff value after checking the new contents and restoring COMMON state. The owner checks that signal before reusing the buffer. After closing the named handles and releasing the objects, any new reader needs a new handoff. The local external-runtime allocator test used its own GPU queue for the upload and final read and confirmed the bytes on the original resource.

Use `vuma_d3d12::shared::patch_shared_buffer` when only parts of the buffer change. It accepts up to eight ordered ranges and rejects a list that omits a changed byte. VUMA writes just those ranges and verifies the entire buffer before and after the write. The report gives the number of GPU write bytes and ranges. `patch_shared_window` accepts an offset to a 4 KiB window inside a larger resource. Byte ranges are relative to that window. The owner still grants exclusive access to the entire D3D12 buffer during the transfer. Add `-BenchmarkCsv target/shared-write-baseline.csv` to the shared hardware script to collect 20 full and 20 partial writes in alternating blocks with the same data changes. Timings include worker start and exit, both GPU readbacks, and validation, with each sample checked by the independent buffer owner.

Reproduce with `scripts/test-gpu-shared.ps1 -RequireDebugLayer`. The external owner runs in a separate process and reuses the same allocation for a second payload after the first readback. [D3D12 shared handles](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createsharedhandle)

Use `vuma_d3d12::shared::run_shared_patch_session` to keep one worker and its D3D12 device open for up to 32 ordered patches of one shared buffer. The owner keeps the named resource and both fences live throughout the session. Supply increasing owner fence values and grant exclusive access per handoff. A failed transfer ends the session. The usual worker timeout includes time between requests. The worker reuses its transfer queue and staging allocations after confirmed completion and opens the shared objects per request. Use `run_shared_window_session` and `patch_window` to choose a different window at each handoff of the same allocation. Run the shared hardware script with `-ReuseBenchmarkCsv target/shared-worker-reuse.csv` to compare fresh and already open workers with the same partial write.

Use `with_allocated_shared_buffer` when VUMA should own the allocation. It checks the driver's allocation size and live DXGI headroom against the caller's cap, initializes and verifies the 4 KiB resource, then publishes the names and producer fence. External users finish GPU access and release their imported references before the callback returns. VUMA closes its resource and fence at the end of the call. A denied request returns `WouldBlock` without publishing a resource. Use `with_fenced_shared_buffer` to require a separate consumer fence and allocate a payload of 4 KiB to 1 MiB. VUMA verifies the whole initial payload before handoff. Use `verify_shared_window` to check a 4 KiB portion, or `verify_shared_range` to check any nonempty range up to 1 MiB in one transfer. Use `with_fenced_shared_uav_buffer` for memory that the consumer binds for shader writes. Return the resource to COMMON before signaling the consumer fence. The external compute test used VUMA to seed its shader buffers and verify output from the shared result buffer. The runtime submitted its shader commands and signaled completion. The consumer signals value 1 after its final GPU work and releases its references before returning. The external runtime test submitted that signal on the same D3D12 queue as its final readback. Without that signal, VUMA reports unconfirmed retirement and closes its own handles. Any references held by the consumer remain the consumer's responsibility. The local external-runtime test confirmed GPU reads from the shared buffer and release of the imported references before retirement.

Use `SharedAllocationPool` to apply one cap across concurrent shared allocations. Pass a per-allocation upper limit. Use `with_uav_buffer` to include shader-writable resources in the same cap as ordinary buffers. The pool first reserves that amount and then charges the actual size reported by the driver. A verified retirement releases its charge even when the client reports an application error. An unconfirmed retirement keeps its charge for the life of the pool. Reusing an unconfirmed charge remains open.

## Native shared allocations

Resolve the optional ABI 1 export `vuma_adapter_shared_allocate`. Supply the shared worker path, three distinct UTF-8 names, initial bytes, a local cap, and a native callback. The callback runs on the exchange thread. It must finish GPU access, signal the consumer fence, and release imported references before returning. VUMA returns a budget-denial status without calling the callback when admission fails. A successful call requires confirmed retirement.

Use `vuma_d3d12::shared::run_budgeted_buffers` for 1 to 32 ordered requests for up to eight read-only buffers under a shared resident cap. Use `run_budgeted_pair` as a convenience for two buffers. Requesting the same slot again keeps it resident and advances its fence. The callback receives the requested slot and its current fence value. Finish GPU work, signal the consumer fence, and close imports before returning. VUMA asks D3D12 for each allocation's size and keeps existing slots resident while the pool has room. On a miss, it evicts the least-recently-used slots needed to admit the request. Use `run_resident_buffers` to receive the list of confirmed evictions. VUMA retires every opened slot at the end.

Use `run_writable_resident_buffers` for clients that write through D3D12 copies. Return the resource to COMMON state and signal completion before releasing imported references. After receiving that signal, VUMA snapshots the latest bytes immediately before eviction and verifies them after restoration. The snapshot uses a CPU readback and adds transfer overhead.

The shared GPU suite demonstrates the live contract with a single external D3D12 client. It keeps its device, queue and pipeline alive, and releases the imported VUMA buffer and fences after each completed dispatch. VUMA handles residency and uses its own readback buffers to verify each handoff. The client dispatches against the imported buffer and returns a completion receipt without allocating a D3D12 buffer.

Native programs can use `vuma_adapter_shared_shader_live` from the adapter header. Each resource and fence name must be unique across the full descriptor array. Use the same namespace prefix for all names to avoid aliases. Invalid descriptors are rejected before either callback runs. Supply the shared worker path, up to eight buffer descriptors, a resident-byte cap, and two callbacks. VUMA calls both on the calling thread. The source returns a slot or `UINT32_MAX` to finish. The consumer dispatches against the named buffer, waits for completion, signals the corresponding consumer fence, and releases its imports.

See the [draft external runtime bridge and acceptance checklist](LIVE_RUNTIME_HANDOFF.md) for a minimal integration slice.

Native clients can call `vuma_adapter_shared_read` after completing GPU work and signaling the consumer fence. Supply the resource name, fence name and value, byte offset, and CPU output storage. VUMA owns the GPU readback storage and updates the caller's output only on success.

Use `read_shared_range` to return actual output bytes from a shared buffer through VUMA-owned readback storage. Wait for the runtime's consumer fence and keep the range exclusively available in COMMON until the readback has finished. The existing `verify_shared_range` service still checks against caller-provided expected bytes.

Native clients can resolve `vuma_adapter_shared_shader_groups` from the VUMA DLL. The source supplies a slot bitmask, or zero to end the session. The consumer receives the members in slot order and must finish GPU use and return all member fences. The receipt array is available only during the callback.

The GPU texture suite checks a copy from a restored VUMA texture into a DXGI composition back buffer. It verifies the back-buffer bytes before confirming retirement. Use `scripts/test-gpu-texture.ps1 -RequireDebugLayer -VerifyPresent` to separately require DXGI presentation and back-buffer rotation.

For floating-point render targets, use `cycle_render_target_rgba32f` in Rust or the native `vuma_adapter_shared_render_target_rgba32f_cycle` export. The initial data consists of four packed little-endian 32-bit floats per pixel. The resource uses DXGI_FORMAT_R32G32B32A32_FLOAT and follows the same callback and fence contract.

Native clients can resolve `vuma_adapter_shared_render_target_cycle` and use the packaged `vuma-d3d12-texture.exe`. Supply tightly packed RGBA8 input. The consumer sees ready values 1, 0, and 2 on the exchange thread. Only resident events grant access. During each resident callback, finish GPU work and signal the corresponding consumer fence before closing the imports.

Use `plan_graphics_allocations` before admitting an RGBA32F render target, an optional RGBA8 input texture, and shader-capable buffers for one draw. Pass the same workers and resource dimensions used for allocation. The planner queries D3D12 for each size and rejects a total above the cap. Give the returned byte allowances to the respective leases and pool. Each worker still checks current DXGI headroom. The plan does not reserve device memory and excludes temporary upload and readback allocations.

Use `graphics_staging_bytes` with the same workers and dimensions to compare the temporary GPU allocation peak against a separate staging cap before submitting a serial draw. Finish each texture transfer outside the lifetime of the shader buffer group, and seed buffers one at a time. The calculation uses D3D12 copy footprints and allocation sizes. Its scope is the workers' GPU upload and readback allocations for one submission.

Share one `GraphicsBudgetPool` among submission threads on the same adapter. Reserve both the resident plan and the staging peak before publishing any allocation. If either cap would be exceeded, `reserve` returns `WouldBlock` without taking capacity from either cap. Release the reservation after every lease has confirmed retirement or when no lease was published. Keep the charge if retirement cannot be confirmed. The pool holds the full per-submission allowances until release, even between transfers, and each worker still checks live DXGI headroom.

`GraphicsBudgetPool::used_bytes` returns a synchronized snapshot of reserved resident and staging bytes, including charges retained after unconfirmed retirement. These are pool reservations, while actual device usage and headroom come from DXGI.

When submissions own separate queues and command allocators, keep a device reference for each submission and release the runtime's device-cache lock before opening VUMA leases or waiting for fences. Give concurrently live submissions distinct resource and fence names. To verify overlap, hold two valid command lists behind separate queue waits, attempt a third draw at the combined cap, then release the waits one at a time and verify the completed frames and the capacity returned after retirement.

Use `cycle_render_target_rgba32f_many` in Rust or the optional ABI 1 export `vuma_adapter_shared_render_target_rgba32f_cycles` with the paired texture worker to keep one RGBA32F render target and its named fences across 1 to 32 migrations. Resolve the optional symbol before enabling the multi-cycle path. At each resident handoff, import the current resource, return it to COMMON after writing or reading, signal the reported consumer value, and release the imports. Each successful restore advances the producer value by one. The final handoff also requires consumer completion before retirement.

Use `cycle_render_target_rgba8` when the external client needs a color render target. VUMA allocates the texture with the render-target flag. The consumer creates an RTV, finishes its graphics work, returns the texture to COMMON, and signals the consumer fence before closing imports.

Use `cycle_writable_rgba8` when a client updates the texture through D3D12 copies. VUMA reads the latest completed pixels before eviction and compares them after restoration. The client must return the texture to COMMON and signal its consumer fence after the copy completes.

Use `cycle_shared_rgba8` for one residency cycle of an immutable texture. VUMA requires the first consumer signal before eviction, checks fresh DXGI headroom before restoration, and compares the entire restored payload before signaling the second handoff. Only unrelated work may run during the evicted callback.

Use `vuma_d3d12::texture::with_shared_rgba8` with the native texture worker to lease a VUMA-owned single-mip RGBA8 texture on the same D3D12 adapter. Pass packed input bytes and a byte cap. Wait for the producer fence, finish all GPU use, return the texture to COMMON, signal the dedicated consumer fence, and close imports before returning.

Use `run_live_shader_groups` in Rust when a dispatch needs multiple shared UAV buffers. Each request lists distinct slot indices. VUMA plans room for the whole request and keeps its resident members protected during eviction. The callback receives the ordered slot and fence pairs only after every member is ready. Return all members to COMMON, signal their individual consumer fences, and release their imports before returning success.

Use `run_live_shader_residency` for requests generated during an active session. The source returns the next slot or `None` to retire the session. Evictions are reported as they occur. Workers allow up to 45 seconds without session progress. The fixed batch APIs still accept up to 32 requests.

Use `run_shader_resident_buffers` when the external client writes via UAVs. VUMA queries the allocation size with the UAV flag, allocates a UAV-capable resource, and uses the writable migration checks. Finish shader work and transition the buffer back to COMMON before signaling the consumer fence and closing imports.

Use `run_shared_migration` to exercise a residency cycle for an unchanged shared payload. The first client signals completion and drops its imports. VUMA then evicts its allocation and lets the caller run independent work. It checks budget again before restoring and verifies the whole payload before publishing producer fence 2. The second consumer must signal completion again before retirement. For 1 to 32 cycles on the same allocation, use `run_shared_migration_cycles`. After each restore, signal the reported ready value on the consumer fence and release all imported references. The next eviction and final retirement both require that signal. Use `SharedAllocationPool::control_migration` to return `MigrationAction::RetireEvicted` at the eviction event and release the allocation without reserving resident bytes again. Call `SharedAllocationPool::migrate_buffer` to enforce the same cap across migrations and regular pooled buffers. The allocation's charge is available to other pooled buffers after confirmed eviction. If restoration cannot reserve space again, the migration ends with `WouldBlock`. The cap applies to resident shared payload allocations. It excludes staging memory and evicted backing storage.

## Native queue handles

C callers can open a queue with `vuma_adapter_queue_open` and the queue worker executable. Each `vuma_adapter_queue_transform` call takes two adjacent 4,096-byte buffers and distinct storage for a receipt. A successful call updates both outputs. A failed transfer preserves both caller ranges. A subsequent call can use a new worker generation after an interrupted receipt.

Use the receipt generation together with its copy and compute fences. A busy handle returns `VUMA_BUSY` and remains valid. Close handles with `vuma_adapter_queue_close` before unloading the DLL. The queue entry points extend ABI version 1. The single-buffer CPU fallback remains available through `vuma_adapter_transform`.
