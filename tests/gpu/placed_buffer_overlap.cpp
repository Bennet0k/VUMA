// SPDX-License-Identifier: MPL-2.0

#include "../../crates/vuma-d3d12/native/direct_batch.hpp"
#include <process.h>
#include <string>

static constexpr UINT64 tile = D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT;

static UINT64 required_heap_size(ID3D12Device* device, const D3D12_RESOURCE_DESC& desc) {
    const auto info = device->GetResourceAllocationInfo(0, 1, &desc);
    if (!info.Alignment || tile % info.Alignment != 0 ||
        info.SizeInBytes < desc.Width || info.SizeInBytes > UINT64_MAX - tile)
        throw std::runtime_error("Invalid allocation layout for overlapping buffers");
    // Both resources have the same description. The second ends one tile later.
    return tile + info.SizeInBytes;
}

static unsigned char expected_byte(size_t index) {
    return static_cast<unsigned char>((13 * index + 19) % 251);
}

static void verify_overlap(const Hardware& hardware, const wchar_t* name, const wchar_t* fence_name,
                           bool seed = false) {
    auto* device = hardware.device.Get();
    Handle exported{nullptr};
    check(device->OpenSharedHandleByName(name, GENERIC_ALL, &exported.value), "Open named overlap heap");
    ComPtr<ID3D12Heap> imported;
    check(device->OpenSharedHandle(exported.value, IID_PPV_ARGS(&imported)), "Import overlap heap");
    Handle fence_handle{nullptr};
    check(device->OpenSharedHandleByName(fence_name, GENERIC_ALL, &fence_handle.value), "Open overlap fence");
    ComPtr<ID3D12Fence> fence;
    check(device->OpenSharedHandle(fence_handle.value, IID_PPV_ARGS(&fence)), "Import overlap fence");
    if (fence->GetCompletedValue() != (seed ? 0u : 1u))
        throw std::runtime_error("Unexpected overlap fence");
    const auto desc = buffer_desc(2 * tile, D3D12_RESOURCE_FLAG_NONE);
    if (imported->GetDesc().SizeInBytes < required_heap_size(device, desc))
        throw std::runtime_error("Imported heap is too small for overlapping buffers");
    ComPtr<ID3D12Resource> second;
    check(device->CreatePlacedResource(imported.Get(), tile, &desc, D3D12_RESOURCE_STATE_COMMON,
                                      nullptr, IID_PPV_ARGS(&second)), "Place second buffer");
    const auto readback = buffer(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                                 D3D12_RESOURCE_FLAG_NONE, tile);
    DirectBatch queue(device);
    auto* list = queue.commands();
    const D3D12_RANGE empty{0, 0}, span{0, tile};
    void* mapped = nullptr;
    if (seed) {
        ComPtr<ID3D12Resource> first;
        check(device->CreatePlacedResource(imported.Get(), 0, &desc, D3D12_RESOURCE_STATE_COMMON,
                                          nullptr, IID_PPV_ARGS(&first)), "Place lease writer");
        const auto upload = buffer(device, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                                   D3D12_RESOURCE_FLAG_NONE, tile);
        check(upload->Map(0, &empty, &mapped), "Map lease input");
        auto* bytes = static_cast<unsigned char*>(mapped);
        for (size_t i = 0; i < tile; ++i) bytes[i] = expected_byte(i);
        upload->Unmap(0, &span);
        transition(list, first.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        list->CopyBufferRegion(first.Get(), tile, upload.Get(), 0, tile);
        transition(list, first.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON);
        queue.finish();
        queue.reopen();
    }
    transition(list, second.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
    list->CopyBufferRegion(readback.Get(), 0, second.Get(), 0, tile);
    transition(list, second.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
    queue.finish();
    check(readback->Map(0, &span, &mapped), "Map overlap output");
    bool same = true;
    const auto* bytes = static_cast<const unsigned char*>(mapped);
    for (size_t i = 0; i < tile && same; ++i)
        same = bytes[i] == expected_byte(i);
    readback->Unmap(0, &empty);
    if (!same) throw std::runtime_error("Overlapping buffer bytes differ");
    if (hardware.debug_layer) validate_debug_messages(device);
    check(fence->Signal(seed ? 1 : 2), "Confirm overlap consumer completed");
}

int wmain(int argc, wchar_t** argv) {
    try {
        const auto hardware = select_hardware();
        if (argc == 4 && std::wstring_view(argv[1]) == L"--lease") {
            verify_overlap(hardware, argv[2], argv[3], true);
            return 0;
        }
        if (argc == 3) {
            verify_overlap(hardware, argv[1], argv[2]);
            return 0;
        }
        if (argc != 2) throw std::runtime_error("Expected the planned heap byte count");
        auto* device = hardware.device.Get();
        const auto desc = buffer_desc(2 * tile, D3D12_RESOURCE_FLAG_NONE);
        D3D12_HEAP_DESC heap_desc{};
        const auto heap_bytes = required_heap_size(device, desc);
        if (std::to_wstring(heap_bytes) != argv[1])
            throw std::runtime_error("Planned heap size differs from driver requirements");
        heap_desc.SizeInBytes = heap_bytes;
        heap_desc.Properties.Type = D3D12_HEAP_TYPE_DEFAULT;
        heap_desc.Properties.CreationNodeMask = heap_desc.Properties.VisibleNodeMask = 1;
        heap_desc.Flags = D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | D3D12_HEAP_FLAG_SHARED;
        ComPtr<ID3D12Heap> heap;
        check(device->CreateHeap(&heap_desc, IID_PPV_ARGS(&heap)), "Create overlap heap");
        ComPtr<ID3D12Resource> first;
        check(device->CreatePlacedResource(heap.Get(), 0, &desc, D3D12_RESOURCE_STATE_COMMON,
                                          nullptr, IID_PPV_ARGS(&first)), "Place first buffer");
        const auto upload = buffer(device, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                                   D3D12_RESOURCE_FLAG_NONE, tile);
        const D3D12_RANGE empty{0, 0}, span{0, tile};
        void* mapped = nullptr;
        check(upload->Map(0, &empty, &mapped), "Map overlap input");
        auto* bytes = static_cast<unsigned char*>(mapped);
        for (size_t i = 0; i < tile; ++i)
            bytes[i] = expected_byte(i);
        upload->Unmap(0, &span);

        DirectBatch queue(device);
        auto* list = queue.commands();
        transition(list, first.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        list->CopyBufferRegion(first.Get(), tile, upload.Get(), 0, tile);
        transition(list, first.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON);
        queue.finish();
        first.Reset();
        if (hardware.debug_layer) validate_debug_messages(device);
        const auto name = std::wstring(L"Local\\VUMA-overlap-") + std::to_wstring(GetCurrentProcessId());
        const auto fence_name = name + L"-fence";
        Handle exported{nullptr};
        check(device->CreateSharedHandle(heap.Get(), nullptr, GENERIC_ALL, name.c_str(), &exported.value),
              "Export overlap heap after GPU completion");
        heap.Reset();
        ComPtr<ID3D12Fence> fence;
        check(device->CreateFence(1, D3D12_FENCE_FLAG_SHARED, IID_PPV_ARGS(&fence)),
              "Create completed producer fence");
        Handle fence_handle{nullptr};
        check(device->CreateSharedHandle(fence.Get(), nullptr, GENERIC_ALL, fence_name.c_str(),
                                        &fence_handle.value), "Export overlap fence");
        if (_wspawnl(_P_WAIT, argv[0], L"placed-buffer-overlap", name.c_str(),
                     fence_name.c_str(), static_cast<const wchar_t*>(nullptr)) != 0 ||
            fence->GetCompletedValue() != 2)
            throw std::runtime_error("Overlap consumer process failed");
        std::printf("PASS | placed_overlap | heap_bytes=%llu | shared_bytes=%llu | imported_heap=1 | cross_process=1 | consumer_fence=2 | debug=%u\n",
                    heap_bytes, tile, unsigned(hardware.debug_layer));
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
