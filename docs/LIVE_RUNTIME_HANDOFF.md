# Live shader handoff: external runtime integration draft

This example is glue for an existing D3D12 runtime, not a new runtime or a
hardware verification result. `examples/native/live_shader_bridge.c` uses only
the public adapter header and adds no ABI entry point. Build the example with
the adapter include directory when the project resumes validation.

## First integration slice

Keep the runtime's original allocator behind a switch. Route just one
deterministic compute workload through VUMA, leaving textures, presentation,
and unrelated allocations on the existing path. Run baseline and VUMA with
the same input, adapter, descriptor layout and shader. Resolve the optional
`vuma_adapter_shared_shader_live` export from the verified ABI 1 DLL, keep its
paired worker executable, and construct descriptors out of data that lives
until the call returns. Use distinct named resources and producer/consumer
fences for every slot and the same DXGI adapter on both sides.

The source hook yields the next ready-to-run slot or `UINT32_MAX` to finish;
do not block inside it waiting for the runtime's producer indefinitely.
Run the synchronous bridge on a runtime-owned thread that can submit GPU work.
Do not hold a lock also needed by the consumer, queue completion, or teardown.

The consumer hook opens the resource and both fences, queues a wait for the
producer value supplied by VUMA, transitions from COMMON, executes the
workload, transitions back to COMMON, and confirms completion. Signal the
matching consumer fence and release all imported references before returning
success. Do not retain descriptors referencing the imported resource after the
handoff. The runtime keeps its own device, queue and pipeline across slots.

For dispatches that need multiple buffers, resolve both `vuma_adapter_shared_shader_groups` and `vuma_adapter_shared_read` after checking ABI 1 and selecting the paired worker. Keep the module loaded through the synchronous session and any readback callbacks. Submit only after the group callback supplies every member. Read completed outputs through VUMA using that member's consumer fence and keep the resource exclusively available until readback returns.

## Normal resource lifetime

For a runtime with an existing physical D3D12 device, set
`VUMA_D3D12_ADAPTER_LUID` in the process environment before starting VUMA
workers. Format the device's adapter LUID as 16 hexadecimal digits, with
the high 32 bits followed by the low 32 bits and no prefix. Leave
`VUMA_D3D12_ADAPTER_INDEX` unset. Keep the selection fixed while VUMA is in
use so placement probes and allocation workers select the same device.

The verified callbacks are synchronous and scoped. A normal runtime can keep a resource alive across multiple command submissions, retain descriptors to it, and create overlapping resources that alias the same address range. Replacing such allocations requires a persistent VUMA lease that survives the creation call and remains available until the final GPU fence and the runtime's resource references are retired. Placement must preserve the runtime's address-range aliasing and its synchronization of CPU writes to sampled textures. The current callback interface does not establish those properties.

The shared-buffer worker supports a resident reuse handoff with increasing fence values. The live shader scheduler uses that handoff within a synchronous session. A persistent interface must also handle abandoned clients and keep allocation charges when GPU completion is unknown.

The Rust `PersistentSharedBuffer` and C shared buffer handles retain a shader buffer across calls. Keep the shared pool alive, signal each reported consumer fence after GPU completion, and close imports before reuse or retirement. An unconfirmed retirement retains the pool charge. Resource aliasing support remains open.

### Integrating a persistent shader buffer through the DLL

For placed buffers that live across calls, resolve `vuma_adapter_shared_heap_open` and `vuma_adapter_shared_heap_close`. Supply offsets and widths, the named heap and consumer fence, and the pool handle. Keep the returned handle until all work using the heap finishes. Sequence overlapping accesses, release imported heap and resource references, and signal consumer fence 1 before closing. For a scoped heap, use `vuma_adapter_shared_heap_allocate` and apply the same rules within its callback.

On a D3D12 Resource Heap Tier 2 adapter, an independent runtime can resolve
`vuma_adapter_shared_mixed_heap_allocate` to lease one heap for both buffers
and single-mip RGBA8 textures. Provide each resource's byte offset and its
width or texture dimensions. Within the callback, import the named heap and
create the resources with the submitted descriptions and offsets. Finish all
GPU access, release the imports, and signal the shared consumer fence to 1
before returning. To keep these resources across submissions, call
`vuma_adapter_shared_mixed_heap_open` with the same description and retain
the returned heap handle in the runtime's allocation record. After the last
GPU use, release the imported resources and heap, signal the consumer fence
to 1, and call `vuma_adapter_shared_heap_close`. Hardware execution through
these exports remains to be verified.

When VUMA should choose the offsets, resolve
`vuma_adapter_shared_packed_mixed_heap_open`. Initialize input offsets to
zero and supply an output array with one entry per buffer and texture. On
success use the returned offsets to create placed resources, in buffer order
followed by texture order. Retire the heap through the same shared fence and
close call. Use explicit offsets for layouts that require aliasing.

A packed request can supply only buffers or only sampled RGBA8 textures.
Set the unused array's count to zero and its pointer to NULL. VUMA then
uses the corresponding dedicated heap category, which is available on Tier 1.

A mixed-heap open can return `VUMA_UNSUPPORTED` when the required feature is
unavailable, or `VUMA_BUDGET_DENIED` when the allocation exceeds the budget.
Both happen before the heap is published. A runtime with a fallback can
choose it at that point. Treat a close failure as a retirement failure and
keep it separate from admission decisions.

The mixed-heap worker gives a pending final consumer fence signal up to
250 ms to arrive after close begins. It releases the budget only for fence
value 1. Keep the existing runtime completion wait on critical paths where a
longer GPU submission could exceed that interval.

For asynchronous shutdown, release the imports and resolve
`vuma_adapter_shared_heap_try_close`. A busy reply leaves the handle
and its budget charge live. Retry once the runtime has evidence the final
signal completed. After the probe confirms the signal, the ordinary
consuming close runs.

An independent runtime can resolve `vuma_adapter_shared_pool_set_cap` to
adjust the pool's admission limit as its workloads change. A lower cap can
block new reservations while the existing resources finish. Their charges
are released through the normal retirement path.
Use `vuma_adapter_shared_pool_budget` to read the current cap, outstanding
charges and available bytes in one call. Available bytes are advisory
because concurrent reservations or an updated cap can change the next
admission result.

To assign buffer offsets as the runtime encounters new allocations, use
`vuma_adapter_shared_buffer_arena_open` and
`vuma_adapter_shared_buffer_arena_place`. Open the named heap once, then
create each buffer at its returned offset. Stop placing buffers before
signaling the final consumer fence and close through the existing heap
functions. The whole reserved capacity counts toward the pool budget.

The Rust API also offers `PlacedBufferArena::open_reusable`. Keep the token
returned by `place_tracked_buffer` in the runtime's resource record. After
releasing the buffer references, pass that token and the queue's completion
value to `release_buffer`. VUMA checks the shared fence before the range
becomes available again. Order aliasing accesses when creating a resource
over an old range, and reserve `BUFFER_ARENA_FINAL_FENCE` for the whole heap.

The corresponding C exports are
`vuma_adapter_shared_buffer_arena_open_reusable`,
`vuma_adapter_shared_buffer_arena_place_tracked`, and
`vuma_adapter_shared_buffer_arena_release`. Keep the returned offset and
ID together. If release reports `VUMA_BUSY`, keep the token for a later
retry. Signal `VUMA_BUFFER_ARENA_FINAL_FENCE` before closing the whole
reusable heap through the existing close functions.

Use `vuma_adapter_shared_buffer_arena_reserve_fence` to let VUMA assign the
completion value for a tracked buffer. Enqueue assigned signals in
increasing order after their buffers' last GPU use, then pass the
assigned value back on release. For batches, call
`vuma_adapter_shared_buffer_arena_defer_release` after dropping all resource
references and queueing the signal. Call `vuma_adapter_shared_buffer_arena_collect`
to check the fence once and return the completed ranges. The native reuse
example uses this path for its final buffer. The next tracked placement also
collects deferred ranges covered by its observed fence without a separate
collect call.

Run the standalone example with `--reuse-buffer` to exercise this route
in the deferred hardware campaign. It places two successive buffers in a
one-range heap, checks that a pending signal and a stale token cannot
release a live range, and compares the two GPU readbacks.

`examples/native/packed_heap_bridge.cpp` is a standalone integration example.
It opens the adapter DLL, places a buffer and a texture in the same VUMA
heap, and uses the buffer to upload pixels to the texture across two queue
submissions. It shows the order for releasing resources and signaling the
heap's retirement fence. Both allocation paths compare the GPU readback
with the same expected RGBA8 bytes, using the driver's row pitch to skip
padding. On Windows, build it from the repository root:

```powershell
. ./scripts/gpu-build.ps1
Build-VumaGpuProgram -Source (Join-Path $PWD 'examples/native/packed_heap_bridge.cpp') `
    -Output (Join-Path $PWD 'target/native-examples/packed-heap-bridge.exe')
```

The executable takes the adapter DLL and paired shared worker paths. If the
mixed heap is unsupported, the example tries a dedicated heap for each
resource under the same VUMA pool. It retires any unused buffer heap if
the texture request fails. Running the example belongs to the deferred
hardware campaign.
With `--allow-fallback`, it accepts a pre-publication unsupported or budget
denial and runs the same GPU work with resources allocated directly by the
runtime. The default requires VUMA admission.

1. Load the adapter DLL and resolve the pool and buffer exports together. Keep the paired shared worker and use the same D3D12 adapter for the worker and the runtime.
2. Open one pool with `vuma_adapter_shared_pool_open`. For each buffer, call `vuma_adapter_shared_buffer_open` with its per-buffer cap, initial payload of 4 KiB to 1 MiB, and three distinct names for the resource and its producer and consumer fences. Store the returned handle and ready value in the runtime's resource record.
3. Import the buffer and fences for a submission. Wait for the producer value, record the work, return the buffer to COMMON, and signal the consumer fence to that ready value after GPU completion. Release the imports before calling `vuma_adapter_shared_buffer_reuse`. Store the returned ready value only on success.
4. After the last completed submission, close the buffer with `vuma_adapter_shared_buffer_close`. A busy status allows retry. Once retirement starts, the handle is consumed even if retirement fails. Query the remaining reserve with `vuma_adapter_shared_pool_used`. An unconfirmed retirement keeps its charge and prevents the pool from closing.
5. Close the pool after its buffers retire and finish all calls before unloading the DLL. Treat a budget denial before publication as a separate outcome from a failure after GPU submission.

Before routing a normal allocation through VUMA, record its resource description, address range, aliases, initial state, CPU write tracking and last GPU use. Admission and fallback must happen before the resource is exposed to the caller. Keep the original allocation path available for unsupported descriptions and ensure that failure after submission retains the charge until completion is independently confirmed. Verify the same workload with both paths and check aliasing, writes, descriptors and retirement over multiple submissions.

## Failure and retirement checklist

| Case | Expected runtime behavior |
| --- | --- |
| Source stops before any request | No consumer work. Return cleanly; no GPU output is claimed. |
| Invalid descriptor / wrong slot | Record the returned status; do not treat it as a valid handoff. A bad later slot does not undo prior GPU work. |
| Budget denied | No consumer call for the denied slot. Do not replay earlier confirmed requests; recover from the last known output on the original path. |
| Import or recording fails before submission | Release partial imports. Record the failed job and whether any commands were submitted. |
| Error after submission or missing consumer signal | Treat completion as unknown. Do not reuse the resource or retry the request on it without independent completion evidence. |
| Successful consumer but failing final session status | The callback count is diagnostic only. Inspect the fence and retirement record; do not mark the entire workload as committed. |

A staged acceptance run should compare the whole output and untouched padding
byte-for-byte, check ordered producer and consumer fence values, exercise the
original allocator fallback before submission, and keep a separate record of
withdrawn vs. completed work. Also compare the residency cap and eventual
release after normal termination. Record adapter, driver, runtime revision,
baseline and VUMA commands, and exact failures separately. Test the existing
C++ fixture first and then apply this bridge to one independently built normal
runtime workload; a fixture result does not establish that integration.

## CPU-only contract fixture

`tests/native/live_shader_bridge_contract.c` drives the bridge with a fake
export and runtime hooks. It checks request ordering, opaque context, fence
values passed to callbacks, and the difference between callback success and
final session success. It also checks budget denial before a consumer call and
consumer failure without an automatic retry. It does not open a shared
resource, submit GPU commands, test retirement, or prove that retry is safe.

Compile the single translation unit (do not link the
example separately) and run it independently of the D3D12 tests:

```bash
mkdir -p target
cc -std=c11 -Wall -Wextra -Werror -I crates/vuma-adapter/include \
  tests/native/live_shader_bridge_contract.c -o target/live_shader_bridge_contract
./target/live_shader_bridge_contract
```

On Windows, run from the repository root in an x64 Developer Command Prompt:

```bat
if not exist target mkdir target
cl /nologo /TC /std:c11 /W4 /WX /Icrates\vuma-adapter\include /Fo:target\live_shader_bridge_contract.obj /Fe:target\live_shader_bridge_contract.exe tests\native\live_shader_bridge_contract.c && target\live_shader_bridge_contract.exe
```

Record the compiler and exit code. This fixture exits silently on success and prints
the failed condition on stderr on failure. A passing result covers the six
mock scenarios. GPU and independent runtime acceptance have separate criteria.

All six scenarios passed with MSVC x64 in C11 mode with /W4 and /WX. The Ubuntu CPU workflow also invokes the standalone test.
