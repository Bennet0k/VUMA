// SPDX-License-Identifier: MPL-2.0

#include "../../crates/vuma-d3d12/native/direct_batch.hpp"
#include <process.h>
#include <string>

static constexpr UINT64 tile = D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT;

static unsigned char expected_byte(size_t index) {
    return static_cast<unsigned char>((13 * index + 19) % 251);
}

static void verify_overlap(const Hardware& hardware, const wchar_t* name, const wchar_t* fence_name) {
    auto* device = hardware.device.Get();
    Handle exported{nullptr};
    check(device->OpenSharedHandleByName(name, GENERIC_ALL, &exported.value), "Open named overlap heap");
    ComPtr<ID3D12Heap> imported;
    check(device->OpenSharedHandle(exported.value, IID_PPV_ARGS(&imported)), "Import overlap heap");
    Handle fence_handle{nullptr};
    check(device->OpenSharedHandleByName(fence_name, GENERIC_ALL, &fence_handle.value), "Open overlap fence");
    ComPtr<ID3D12Fence> fence;
    check(device->OpenSharedHandle(fence_handle.value, IID_PPV_ARGS(&fence)), "Import overlap fence");
    if (fence->GetCompletedValue() != 1) throw std::runtime_error("Missing producer fence");
    const auto desc = buffer_desc(2 * tile, D3D12_RESOURCE_FLAG_NONE);
    ComPtr<ID3D12Resource> second;
    check(device->CreatePlacedResource(imported.Get(), tile, &desc, D3D12_RESOURCE_STATE_COMMON,
                                      nullptr, IID_PPV_ARGS(&second)), "Place second buffer");
    const auto readback = buffer(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                                 D3D12_RESOURCE_FLAG_NONE, tile);
    DirectBatch queue(device);
    auto* list = queue.commands();
    transition(list, second.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
    list->CopyBufferRegion(readback.Get(), 0, second.Get(), 0, tile);
    transition(list, second.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
    queue.finish();
    const D3D12_RANGE empty{0, 0}, span{0, tile};
    void* mapped = nullptr;
    check(readback->Map(0, &span, &mapped), "Map overlap output");
    bool same = true;
    const auto* bytes = static_cast<const unsigned char*>(mapped);
    for (size_t i = 0; i < tile && same; ++i)
        same = bytes[i] == expected_byte(i);
    readback->Unmap(0, &empty);
    if (!same) throw std::runtime_error("Overlapping buffer bytes differ");
    if (hardware.debug_layer) validate_debug_messages(device);
    check(fence->Signal(2), "Confirm overlap consumer completed");
}

int wmain(int argc, wchar_t** argv) {
    try {
        const auto hardware = select_hardware();
        if (argc == 3) {
            verify_overlap(hardware, argv[1], argv[2]);
            return 0;
        }
        if (argc != 1) throw std::runtime_error("Unexpected overlap probe arguments");
        auto* device = hardware.device.Get();
        const auto desc = buffer_desc(2 * tile, D3D12_RESOURCE_FLAG_NONE);
        D3D12_HEAP_DESC heap_desc{};
        heap_desc.SizeInBytes = 3 * tile;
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
                    3 * tile, tile, unsigned(hardware.debug_layer));
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
