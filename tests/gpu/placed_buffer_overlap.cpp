// SPDX-License-Identifier: MPL-2.0

#include "../../crates/vuma-d3d12/native/direct_batch.hpp"

int wmain() {
    try {
        const auto hardware = select_hardware();
        auto* device = hardware.device.Get();
        constexpr UINT64 tile = D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT;
        const auto desc = buffer_desc(2 * tile, D3D12_RESOURCE_FLAG_NONE);
        D3D12_HEAP_DESC heap_desc{};
        heap_desc.SizeInBytes = 3 * tile;
        heap_desc.Properties.Type = D3D12_HEAP_TYPE_DEFAULT;
        heap_desc.Properties.CreationNodeMask = heap_desc.Properties.VisibleNodeMask = 1;
        heap_desc.Flags = D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | D3D12_HEAP_FLAG_SHARED;
        ComPtr<ID3D12Heap> heap;
        check(device->CreateHeap(&heap_desc, IID_PPV_ARGS(&heap)), "Create overlap heap");
        ComPtr<ID3D12Resource> first, second;
        check(device->CreatePlacedResource(heap.Get(), 0, &desc, D3D12_RESOURCE_STATE_COMMON,
                                          nullptr, IID_PPV_ARGS(&first)), "Place first buffer");
        Handle exported{nullptr};
        check(device->CreateSharedHandle(heap.Get(), nullptr, GENERIC_ALL, nullptr, &exported.value),
              "Export overlap heap");
        ComPtr<ID3D12Heap> imported;
        check(device->OpenSharedHandle(exported.value, IID_PPV_ARGS(&imported)), "Import overlap heap");
        check(device->CreatePlacedResource(imported.Get(), tile, &desc, D3D12_RESOURCE_STATE_COMMON,
                                          nullptr, IID_PPV_ARGS(&second)), "Place second buffer");
        const auto upload = buffer(device, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                                   D3D12_RESOURCE_FLAG_NONE, tile);
        const auto readback = buffer(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                                     D3D12_RESOURCE_FLAG_NONE, tile);
        const D3D12_RANGE empty{0, 0}, span{0, tile};
        void* mapped = nullptr;
        check(upload->Map(0, &empty, &mapped), "Map overlap input");
        std::vector<unsigned char> expected(tile);
        for (size_t i = 0; i < expected.size(); ++i)
            expected[i] = static_cast<unsigned char>((13 * i + 19) % 251);
        std::memcpy(mapped, expected.data(), expected.size());
        upload->Unmap(0, &span);

        DirectBatch queue(device);
        auto* list = queue.commands();
        transition(list, first.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        list->CopyBufferRegion(first.Get(), tile, upload.Get(), 0, tile);
        transition(list, first.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON);
        queue.finish();
        first.Reset();
        heap.Reset();
        CloseHandle(exported.value);
        exported.value = nullptr;

        // Separate, fence-ordered submissions use the advanced aliasing model.
        queue.reopen();
        transition(list, second.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
        list->CopyBufferRegion(readback.Get(), 0, second.Get(), 0, tile);
        transition(list, second.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
        queue.finish();
        check(readback->Map(0, &span, &mapped), "Map overlap output");
        const bool same = std::memcmp(mapped, expected.data(), expected.size()) == 0;
        readback->Unmap(0, &empty);
        if (!same) throw std::runtime_error("Overlapping buffer bytes differ");
        if (hardware.debug_layer) validate_debug_messages(device);
        std::printf("PASS | placed_overlap | heap_bytes=%llu | shared_bytes=%llu | imported_heap=1 | debug=%u\n",
                    3 * tile, tile, unsigned(hardware.debug_layer));
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
