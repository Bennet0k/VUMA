// SPDX-License-Identifier: MPL-2.0

#include "../../crates/vuma-d3d12/native/compute.hpp"
#include <string_view>

static constexpr UINT TileBytes = D3D12_TILED_RESOURCE_TILE_SIZE_IN_BYTES;
static constexpr UINT VirtualTiles = 4;
static constexpr UINT64 VirtualBytes = UINT64{VirtualTiles} * TileBytes;

static void map_tile(ID3D12CommandQueue* queue, ID3D12Resource* resource, UINT tile, ID3D12Heap* heap) {
    const D3D12_TILED_RESOURCE_COORDINATE coordinate{tile, 0, 0, 0};
    D3D12_TILE_REGION_SIZE size{};
    size.NumTiles = 1;
    const auto flag = heap ? D3D12_TILE_RANGE_FLAG_NONE : D3D12_TILE_RANGE_FLAG_NULL;
    const UINT heap_offset = 0;
    const UINT count = 1;
    queue->UpdateTileMappings(resource, 1, &coordinate, &size, heap, 1, &flag,
                              heap ? &heap_offset : nullptr, &count, D3D12_TILE_MAPPING_FLAG_NONE);
}

static UINT64 run(const Hardware& hardware, bool sparse) {
    const auto& device = hardware.device;
    const auto desc = buffer_desc(VirtualBytes, D3D12_RESOURCE_FLAG_NONE);

    ComPtr<ID3D12Resource> data;
    ComPtr<ID3D12Heap> heap;
    if (sparse) {
        check(device->CreateReservedResource(&desc, D3D12_RESOURCE_STATE_COMMON, nullptr,
                                             IID_PPV_ARGS(&data)), "CreateReservedResource");
        UINT tiles = 0;
        device->GetResourceTiling(data.Get(), &tiles, nullptr, nullptr, nullptr, 0, nullptr);
        if (tiles != VirtualTiles)
            throw std::runtime_error("Unexpected tile count for reserved buffer");

        D3D12_HEAP_DESC heap_desc{};
        heap_desc.SizeInBytes = TileBytes;
        heap_desc.Properties.Type = D3D12_HEAP_TYPE_DEFAULT;
        heap_desc.Properties.CreationNodeMask = 1;
        heap_desc.Properties.VisibleNodeMask = 1;
        heap_desc.Flags = D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS;
        check(device->CreateHeap(&heap_desc, IID_PPV_ARGS(&heap)), "CreateHeap");
    } else {
        data = buffer(device.Get(), D3D12_HEAP_TYPE_DEFAULT,
                      D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_FLAG_NONE, VirtualBytes);
    }

    const auto upload = buffer(device.Get(), D3D12_HEAP_TYPE_UPLOAD,
                               D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_RESOURCE_FLAG_NONE);
    const auto readback = buffer(device.Get(), D3D12_HEAP_TYPE_READBACK,
                                 D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE);
    D3D12_COMMAND_QUEUE_DESC queue_desc{};
    queue_desc.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> list;
    ComPtr<ID3D12Fence> fence;
    check(device->CreateCommandQueue(&queue_desc, IID_PPV_ARGS(&queue)), "CreateCommandQueue");
    check(device->CreateCommandAllocator(queue_desc.Type, IID_PPV_ARGS(&allocator)), "CreateCommandAllocator");
    check(device->CreateCommandList(0, queue_desc.Type, allocator.Get(), nullptr,
                                    IID_PPV_ARGS(&list)), "CreateCommandList");
    check(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "CreateFence");
    Handle event;
    if (!event.value) throw std::runtime_error("CreateEvent failed");

    constexpr UINT first_tile = 1;
    constexpr UINT second_tile = 3;
    UINT mapping_calls = 0;
    UINT64 last_fence = 0;
    for (UINT pass = 0; pass < 2; ++pass) {
        if (pass != 0) {
            // The previous loop confirmed the fence and validated the result.
            // Only now may we reset the allocator and reuse the upload memory.
            check(allocator->Reset(), "Reset allocator after completed fence");
            check(list->Reset(allocator.Get(), nullptr), "Reset command list");
        }
        const UINT tile = pass == 0 ? first_tile : second_tile;
        const UINT64 offset = UINT64{tile} * TileBytes + 128;
        Bytes expected{};
        for (size_t i = 0; i < expected.size(); ++i)
            expected[i] = static_cast<unsigned char>((i * (pass == 0 ? 13 : 31) + pass) % 251);

        void* mapped = nullptr;
        const D3D12_RANGE empty{0, 0};
        const D3D12_RANGE payload{0, Payload};
        check(upload->Map(0, &empty, &mapped), "Map upload");
        std::memcpy(mapped, expected.data(), expected.size());
        upload->Unmap(0, &payload);

        if (sparse) {
            D3D12_RESOURCE_BARRIER alias{};
            alias.Type = D3D12_RESOURCE_BARRIER_TYPE_ALIASING;
            alias.Aliasing.pResourceAfter = data.Get();
            list->ResourceBarrier(1, &alias);
        }
        transition(list.Get(), data.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        list->CopyBufferRegion(data.Get(), offset, upload.Get(), 0, Payload);
        transition(list.Get(), data.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE);
        list->CopyBufferRegion(readback.Get(), 0, data.Get(), offset, Payload);
        transition(list.Get(), data.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
        check(list->Close(), "Close sparse command list");

        const UINT64 target = pass + 1;
        check(fence->SetEventOnCompletion(target, event.value), "SetEventOnCompletion");
        if (sparse) {
            if (pass != 0) {
                map_tile(queue.Get(), data.Get(), first_tile, nullptr);
                ++mapping_calls;
            }
            map_tile(queue.Get(), data.Get(), tile, heap.Get());
            ++mapping_calls;
        }
        ID3D12CommandList* submission[]{list.Get()};
        queue->ExecuteCommandLists(1, submission);
        if (FAILED(queue->Signal(fence.Get(), target)) ||
            WaitForSingleObject(event.value, 30000) != WAIT_OBJECT_0)
            abort_submission("Sparse probe submission failed to signal completion");
        last_fence = fence->GetCompletedValue();
        if (last_fence != target || FAILED(device->GetDeviceRemovedReason()))
            abort_submission("Sparse probe fence did not certify completion");

        check(readback->Map(0, &payload, &mapped), "Map readback");
        const bool same = std::memcmp(mapped, expected.data(), expected.size()) == 0;
        readback->Unmap(0, &empty);
        if (!same) throw std::runtime_error("Readback mismatch after tile transfer");
    }

    if (hardware.debug_layer) validate_debug_messages(device.Get());
    std::wprintf(L"Hardware adapter: %ls | debug_layer=%ls\n", hardware.adapter.Description,
                 hardware.debug_layer ? L"enabled" : L"unavailable");
    if (sparse) {
        std::wprintf(L"virtual_bytes=%llu | heap_bytes=%llu | mapped_tiles_at_once=1 | mapping_calls=%u | tiles=%u->%u\n",
                     VirtualBytes, heap->GetDesc().SizeInBytes, mapping_calls, first_tile, second_tile);
    } else {
        const auto info = device->GetResourceAllocationInfo(0, 1, &desc);
        std::wprintf(L"committed_buffer_bytes=%llu | allocation_bytes=%llu | mapping_calls=0\n",
                     VirtualBytes, info.SizeInBytes);
    }
    return last_fence;
}

int wmain(int argc, wchar_t** argv) {
    try {
        bool committed = false;
        bool require_sparse = false;
        bool require_debug = false;
        for (int i = 1; i < argc; ++i) {
            const std::wstring_view arg = argv[i];
            if (arg == L"--committed") committed = true;
            else if (arg == L"--require-sparse") require_sparse = true;
            else if (arg == L"--require-debug") require_debug = true;
            else throw std::runtime_error("Invalid sparse probe argument");
        }
        if (committed && require_sparse) throw std::runtime_error("Conflicting sparse probe arguments");

        const auto hardware = select_hardware();
        if (require_debug && !hardware.debug_layer)
            throw std::runtime_error("D3D12 debug layer required");
        D3D12_FEATURE_DATA_D3D12_OPTIONS options{};
        check(hardware.device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, &options, sizeof(options)),
              "CheckFeatureSupport for tiled resources");
        const bool sparse = !committed && options.TiledResourcesTier >= D3D12_TILED_RESOURCES_TIER_1;
        if (!committed && !sparse) {
            if (require_sparse) throw std::runtime_error("Tiled resources tier 1 is required");
            std::wprintf(L"SKIP | sparse unsupported | running committed fallback\n");
        }
        const auto last_fence = run(hardware, sparse);
        std::wprintf(L"PASS | %ls | bytes_verified=%u | last_fence=%llu\n",
                     sparse ? L"reserved" : L"committed", 2 * Payload, last_fence);
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
