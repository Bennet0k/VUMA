# WDDM limitations

Under WDDM 2.0, GPU virtual addresses belong to a per-process address space and can stay stable over allocation movement. In GpuMmu, GPU page tables may point to local or system memory. IoMmu can share CPU page tables and is limited to system memory in the described WDDM 2.0 model. VUMA therefore keeps guest address translation separate from CPU pointers and D3D12 resource addresses. [Microsoft WDDM GPU virtual memory](https://learn.microsoft.com/en-us/windows-hardware/drivers/display/gpu-virtual-memory-in-wddm-2-0).

D3D12 resource binding, GPU ordering, and residency remain explicit application responsibilities. Observe local/non-local DXGI budget per node through `IDXGIAdapter3`, and record unsupported capabilities so the runtime can choose staged copies and conservative budgets. [DXGI budget API](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_4/nf-dxgi1_4-idxgiadapter3-queryvideomemoryinfo).
