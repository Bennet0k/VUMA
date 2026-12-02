# Direct3D 12 memory model

| API or capability | Use and initial fallback |
| --- | --- |
| Device, heap, resource, fence, command queue, command list | Windows 10 D3D12 baseline interfaces. Probe actual device creation and shader support. CPU model remains available when device setup fails. |
| `CreatePlacedResource`, `CreateReservedResource` | Use placed resources for managed heaps and reserved resources for sparse experiments. Check tiled-resource tier and descriptor compatibility before attempting reservation. Fall back to committed buffers for the first supported resource class. |
| `UpdateTileMappings`, `CopyTileMappings`, `GetResourceTiling` | Queue tile-map changes and derive per-resource tiling. Treat mapped tile lifetime and GPU use as fence-dependent. Fall back to a committed resource where sparse mapping is unavailable. |
| `CopyBufferRegion`, `CopyTextureRegion`, `GetCopyableFootprints` | Use staged buffers for explicit transfers and compute texture footprints from the host resource description. Keep texture translation outside the initial byte-buffer support. |
| GPU virtual address and resource binding tier | Use the returned buffer address for GPU binding. Probe binding tier and choose a compatible descriptor strategy. |
| Legacy and Enhanced Barriers | The probe uses legacy transitions and a UAV barrier. Detect enhanced-barrier support through Options12 before using enhanced barriers. |
| `MakeResident`, `Evict`, `EnqueueMakeResident` | Track authoritative data and keep referenced objects resident through completion. Query the Device3 interface for deferred residency and use synchronous residency where needed. |
| `QueryVideoMemoryInfo` | Query the adapter's local and non-local budget. A failed query calls for a conservative runtime cap. |
| `UMA`, `CacheCoherentUMA`, Options16 GPU upload heaps | Query device features. Use conventional upload/default/readback heaps as the baseline. Resizable BAR is insufficient evidence of an available GPU upload heap. |
| `VirtualAlloc`, `VirtualProtect`, `VirtualAlloc2`, vectored exception handling | The prototype uses explicit accesses. `VirtualAlloc2` requires a newer Windows 10 baseline and should be probed before a future reserved-placeholder implementation. Avoid exception handlers for initial access tracking. |

Sources and platform requirements. [D3D12 interface reference](https://learn.microsoft.com/en-us/windows/win32/direct3d12/direct3d-12-reference), [heap and resources specification](https://microsoft.github.io/DirectX-Specs/d3d/ResourceHeaps.html), [enhanced barriers](https://microsoft.github.io/DirectX-Specs/d3d/D3D12EnhancedBarriers.html), [GPU upload heaps](https://microsoft.github.io/DirectX-Specs/d3d/D3D12GPUUploadHeaps.html), [DXGI budgets](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_4/nf-dxgi1_4-idxgiadapter3-queryvideomemoryinfo), [VirtualAlloc2 requirements](https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/nf-memoryapi-virtualalloc2).

The baseline table groups interfaces by role. A per-API OS build and vendor compatibility matrix remains open before release.
