// SPDX-License-Identifier: MPL-2.0

#include "compute.hpp"
#include <fcntl.h>
#include <io.h>
#include <string_view>

static constexpr UINT Tile = D3D12_TILED_RESOURCE_TILE_SIZE_IN_BYTES;
static constexpr UINT Tiles = 4;
static constexpr UINT64 VirtualBytes = UINT64{Tile} * Tiles;

static void map_tile(ID3D12CommandQueue* queue, ID3D12Resource* resource, UINT tile,
                     ID3D12Heap* heap, UINT slot) {
    const D3D12_TILED_RESOURCE_COORDINATE coordinate{tile, 0, 0, 0};
    D3D12_TILE_REGION_SIZE size{};
    size.NumTiles = 1;
    const auto flag = heap ? D3D12_TILE_RANGE_FLAG_NONE : D3D12_TILE_RANGE_FLAG_NULL;
    const UINT count = 1;
    queue->UpdateTileMappings(resource, 1, &coordinate, &size, heap, 1, &flag,
                             heap ? &slot : nullptr, &count, D3D12_TILE_MAPPING_FLAG_NONE);
}

static void record(ID3D12GraphicsCommandList* list, ID3D12Resource* data, ID3D12Resource* upload,
                   ID3D12Resource* readback, UINT tile, UINT index, bool writes, bool remapped) {
    if (remapped) {
        D3D12_RESOURCE_BARRIER alias{};
        alias.Type = D3D12_RESOURCE_BARRIER_TYPE_ALIASING;
        alias.Aliasing.pResourceAfter = data;
        list->ResourceBarrier(1, &alias);
    }
    const UINT64 offset = UINT64{tile} * Tile;
    const UINT staging = index * Payload;
    if (writes) {
        transition(list, data, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        list->CopyBufferRegion(data, offset, upload, staging, Payload);
        transition(list, data, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE);
    } else {
        transition(list, data, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
    }
    list->CopyBufferRegion(readback, staging, data, offset, Payload);
    transition(list, data, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
}

static void run(const Hardware& hardware, bool sparse, const std::array<UINT, 3>& tiles,
                const std::array<Bytes, 3>& input) {
    const auto& device = hardware.device;
    const auto desc = buffer_desc(VirtualBytes, D3D12_RESOURCE_FLAG_NONE);
    ComPtr<ID3D12Heap> heap;
    std::array<ComPtr<ID3D12Resource>, 2> data;
    UINT64 allocated = 0;
    if (sparse) {
        D3D12_HEAP_DESC heap_desc{};
        heap_desc.SizeInBytes = 2 * Tile;
        heap_desc.Properties.Type = D3D12_HEAP_TYPE_DEFAULT;
        heap_desc.Properties.CreationNodeMask = heap_desc.Properties.VisibleNodeMask = 1;
        heap_desc.Flags = D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS;
        check(device->CreateHeap(&heap_desc, IID_PPV_ARGS(&heap)), "Create shared tile heap");
        allocated = heap->GetDesc().SizeInBytes;
        for (auto& resource : data) {
            check(device->CreateReservedResource(&desc, D3D12_RESOURCE_STATE_COMMON, nullptr,
                                                 IID_PPV_ARGS(&resource)), "Create reserved buffer");
            UINT count = 0;
            device->GetResourceTiling(resource.Get(), &count, nullptr, nullptr, nullptr, 0, nullptr);
            if (count != Tiles) throw std::runtime_error("Unexpected virtual tile count");
        }
    } else {
        for (auto& resource : data) {
            resource = buffer(device.Get(), D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON,
                              D3D12_RESOURCE_FLAG_NONE, VirtualBytes);
        }
        const auto info = device->GetResourceAllocationInfo(0, 1, &desc);
        if (info.SizeInBytes != VirtualBytes) throw std::runtime_error("Unexpected committed allocation size");
        allocated = 2 * info.SizeInBytes;
    }

    const auto upload = buffer(device.Get(), D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                               D3D12_RESOURCE_FLAG_NONE, 2 * Payload);
    const auto readback = buffer(device.Get(), D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                                 D3D12_RESOURCE_FLAG_NONE, 2 * Payload);
    D3D12_COMMAND_QUEUE_DESC queue_desc{};
    queue_desc.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> list;
    ComPtr<ID3D12Fence> fence;
    check(device->CreateCommandQueue(&queue_desc, IID_PPV_ARGS(&queue)), "Create queue");
    check(device->CreateCommandAllocator(queue_desc.Type, IID_PPV_ARGS(&allocator)), "Create allocator");
    check(device->CreateCommandList(0, queue_desc.Type, allocator.Get(), nullptr,
                                    IID_PPV_ARGS(&list)), "Create command list");
    check(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "Create fence");
    Handle event;
    if (!event.value) throw std::runtime_error("CreateEvent failed");

    std::array<Bytes, 4> output{};
    std::array<UINT64, 2> completed{};
    unsigned map_calls = 0;
    for (UINT pass = 0; pass < 2; ++pass) {
        const bool first = pass == 0;
        if (!first) {
            if (completed[0] != 1) throw std::runtime_error("Tile still in flight");
            check(allocator->Reset(), "Reset completed allocator");
            check(list->Reset(allocator.Get(), nullptr), "Reset completed list");
        }
        const UINT tile_a = first ? tiles[0] : tiles[2];
        const D3D12_RANGE empty{0, 0};
        const D3D12_RANGE written{0, first ? 2 * Payload : Payload};
        const D3D12_RANGE payload{0, 2 * Payload};
        void* mapped = nullptr;
        check(upload->Map(0, &empty, &mapped), "Map upload");
        auto* bytes = static_cast<unsigned char*>(mapped);
        std::memcpy(bytes, input[first ? 0 : 2].data(), Payload);
        if (first) std::memcpy(bytes + Payload, input[1].data(), Payload);
        upload->Unmap(0, &written);
        record(list.Get(), data[0].Get(), upload.Get(), readback.Get(), tile_a, 0, true, sparse);
        record(list.Get(), data[1].Get(), upload.Get(), readback.Get(), tiles[1], 1, first, sparse && first);
        check(list->Close(), "Close shared-pool list");

        const UINT64 target = pass + 1;
        check(fence->SetEventOnCompletion(target, event.value), "Register fence event");
        if (sparse) {
            if (first) map_tile(queue.Get(), data[1].Get(), tiles[1], heap.Get(), 1);
            else map_tile(queue.Get(), data[0].Get(), tiles[0], nullptr, 0);
            map_tile(queue.Get(), data[0].Get(), tile_a, heap.Get(), 0);
            map_calls += 2;
        }
        ID3D12CommandList* submission[]{list.Get()};
        queue->ExecuteCommandLists(1, submission);
        if (FAILED(queue->Signal(fence.Get(), target)) ||
            WaitForSingleObject(event.value, 15000) != WAIT_OBJECT_0)
            abort_submission("Shared-pool fence did not signal");
        completed[pass] = fence->GetCompletedValue();
        if (completed[pass] != target || FAILED(device->GetDeviceRemovedReason()))
            abort_submission("Shared-pool fence did not confirm completion");

        check(readback->Map(0, &payload, &mapped), "Map readback");
        const auto* read = static_cast<const unsigned char*>(mapped);
        std::memcpy(output[2 * pass].data(), read, Payload);
        std::memcpy(output[2 * pass + 1].data(), read + Payload, Payload);
        readback->Unmap(0, &empty);
    }
    if (hardware.debug_layer) validate_debug_messages(device.Get());
    char adapter[512]{};
    if (!WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, hardware.adapter.Description, -1,
                             adapter, sizeof(adapter), nullptr, nullptr))
        throw std::runtime_error("Cannot encode D3D12 adapter name");
    if (std::printf("VUMA-SPARSE/1\n%s\n%s %u %llu %llu %u %llu\n", adapter,
                    sparse ? "reserved" : "committed", unsigned(hardware.debug_layer),
                    completed[0], completed[1], map_calls, allocated) < 0 ||
        std::fwrite(output.data(), sizeof(Bytes), output.size(), stdout) != output.size() ||
        std::fflush(stdout) != 0)
        throw std::runtime_error("Cannot write sparse completion");
}

int wmain(int argc, wchar_t** argv) {
    try {
        if (argc != 5) throw std::runtime_error("Expected mode and three tile indices");
        const std::wstring_view mode = argv[1];
        if (mode != L"--auto" && mode != L"--committed") throw std::runtime_error("Invalid mode");
        std::array<UINT, 3> tiles{};
        for (unsigned i = 0; i < tiles.size(); ++i) {
            const std::wstring_view text = argv[i + 2];
            if (text.size() != 1 || text[0] < L'0' || text[0] >= L'0' + Tiles)
                throw std::runtime_error("Invalid tile");
            tiles[i] = static_cast<UINT>(text[0] - L'0');
        }
        if (tiles[0] == tiles[2]) throw std::runtime_error("Expected a different remapped tile");
        if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0)
            throw std::runtime_error("Cannot configure the worker pipes");
        std::array<Bytes, 3> input{};
        if (std::fread(input.data(), sizeof(Bytes), input.size(), stdin) != input.size() ||
            std::fgetc(stdin) != EOF || std::ferror(stdin))
            throw std::runtime_error("Invalid sparse input");
        const auto hardware = select_hardware();
        D3D12_FEATURE_DATA_D3D12_OPTIONS options{};
        check(hardware.device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, &options, sizeof(options)),
              "Check tiled resources");
        run(hardware, mode == L"--auto" && options.TiledResourcesTier >= D3D12_TILED_RESOURCES_TIER_1,
            tiles, input);
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
