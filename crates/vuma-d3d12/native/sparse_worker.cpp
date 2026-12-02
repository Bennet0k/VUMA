// SPDX-License-Identifier: MPL-2.0

#include "compute.hpp"
#include <fcntl.h>
#include <io.h>
#include <string_view>
static constexpr size_t MaxStages = 16;
static constexpr UINT MaxPoolItems = 8;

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

struct Access {
    UINT resource;
    UINT tile;
    bool write;

    bool same_tile(const Access& other) const {
        return resource == other.resource && tile == other.tile;
    }
};

using Stage = std::vector<Access>;
using Payloads = std::vector<Bytes>;

struct PoolShape {
    UINT resources = 2;
    UINT slots = 2;
    bool session = false;
    bool interactive = false;
};

static UINT pool_count(std::wstring_view text) {
    if (text.size() != 1 || text.front() < L'1' || text.front() > L'0' + MaxPoolItems)
        throw std::runtime_error("Invalid sparse pool size");
    return UINT(text.front() - L'0');
}

template <class Char>
static Stage parse_stage(std::basic_string_view<Char> text, const PoolShape& shape) {
    if (text.size() != 3 * shape.slots) throw std::runtime_error("Invalid stage width");
    Stage stage(shape.slots);
    for (size_t lane = 0; lane < stage.size(); ++lane) {
        const auto id = text[3 * lane], tile = text[3 * lane + 1], write = text[3 * lane + 2];
        if (id < '0' || UINT(id - '0') >= shape.resources || tile < '0' || UINT(tile - '0') >= Tiles || (write != '0' && write != '1'))
            throw std::runtime_error("Invalid stage access");
        stage[lane] = {UINT(id - '0'), UINT(tile - '0'), write == '1'};
    }
    return stage;
}

static std::vector<bool> validate_stage(const Stage& stage, const Stage* previous) {
    std::vector<bool> changed(stage.size());
    for (UINT lane = 0; lane < stage.size(); ++lane) {
        for (UINT earlier = 0; earlier < lane; ++earlier) {
            if (stage[lane].same_tile(stage[earlier]))
                throw std::runtime_error("A virtual tile cannot occupy two slots");
        }
        changed[lane] = !previous || !stage[lane].same_tile((*previous)[lane]);
        if (changed[lane] && !stage[lane].write)
            throw std::runtime_error("Expected a write on new mappings");
    }
    return changed;
}

static void run(const Hardware& hardware, bool sparse, const PoolShape& shape,
                const std::vector<Stage>& stages, const std::vector<Payloads>& input) {
    const auto& device = hardware.device;
    const auto desc = buffer_desc(VirtualBytes, D3D12_RESOURCE_FLAG_NONE);
    ComPtr<ID3D12Heap> heap;
    const auto [resources, slots, session, interactive] = shape;
    const auto staging_bytes = slots * Payload;
    std::vector<ComPtr<ID3D12Resource>> data(resources);
    UINT64 allocated = 0;
    if (sparse) {
        D3D12_HEAP_DESC heap_desc{};
        heap_desc.SizeInBytes = slots * Tile;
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
        allocated = data.size() * info.SizeInBytes;
    }

    const auto upload = buffer(device.Get(), D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                               D3D12_RESOURCE_FLAG_NONE, staging_bytes);
    const auto readback = buffer(device.Get(), D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                                 D3D12_RESOURCE_FLAG_NONE, staging_bytes);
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

    std::vector<Payloads> output(stages.size());
    UINT64 completed = 0;
    unsigned map_calls = 0;
    std::vector<std::pair<UINT64, unsigned>> receipts;
    receipts.reserve(stages.size());
    char adapter[512]{};
    if (!WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, hardware.adapter.Description, -1,
                             adapter, sizeof(adapter), nullptr, nullptr))
        throw std::runtime_error("Cannot encode D3D12 adapter name");
    const auto* mode = sparse ? "reserved" : "committed";
    if (interactive) {
        std::printf("VUMA-SPARSE-OPEN/1\n%s\n%s %u %llu\n", adapter, mode,
                    unsigned(hardware.debug_layer), allocated);
        if (std::fflush(stdout) != 0) throw std::runtime_error("Cannot report sparse worker readiness");
    }
    Stage previous{};
    for (size_t pass = 0; pass < (interactive ? MaxStages : stages.size()); ++pass) {
        Stage stage{};
        Payloads stage_input(slots);
        if (interactive) {
            char header[3 * MaxPoolItems + 2]{};
            if (!std::fgets(header, sizeof(header), stdin)) {
                if (std::feof(stdin) && !std::ferror(stdin)) return;
                throw std::runtime_error("Cannot read sparse stage");
            }
            std::string_view text(header);
            if (text.empty() || text.back() != '\n') throw std::runtime_error("Invalid sparse stage header");
            text.remove_suffix(1);
            stage = parse_stage(text, shape);
            if (std::fread(stage_input.data(), sizeof(Bytes), stage_input.size(), stdin) != stage_input.size())
                throw std::runtime_error("Incomplete sparse stage payload");
        } else {
            stage = stages[pass];
            stage_input = input[pass];
        }
        const auto changed = validate_stage(stage, pass ? &previous : nullptr);
        if (pass != 0) {
            if (completed != pass) throw std::runtime_error("Tile still in flight");
            check(allocator->Reset(), "Reset completed allocator");
            check(list->Reset(allocator.Get(), nullptr), "Reset completed list");
        }
        const auto previous_map_calls = map_calls;
        const D3D12_RANGE empty{0, 0};
        const D3D12_RANGE written{0, staging_bytes};
        const D3D12_RANGE payload{0, staging_bytes};
        void* mapped = nullptr;
        check(upload->Map(0, &empty, &mapped), "Map upload");
        auto* bytes = static_cast<unsigned char*>(mapped);
        for (UINT lane = 0; lane < stage.size(); ++lane)
            std::memcpy(bytes + lane * Payload, stage_input[lane].data(), Payload);
        upload->Unmap(0, &written);
        for (UINT lane = 0; lane < stage.size(); ++lane) {
            const auto& access = stage[lane];
            record(list.Get(), data[access.resource].Get(), upload.Get(), readback.Get(),
                   access.tile, lane, access.write, sparse && changed[lane]);
        }
        check(list->Close(), "Close shared-pool list");

        const UINT64 target = pass + 1;
        check(fence->SetEventOnCompletion(target, event.value), "Register fence event");
        if (sparse) {
            // Clear previous mappings before assigning either slot. The previous
            // stage fence covers every access to both mappings.
            if (pass != 0) {
                for (UINT lane = 0; lane < stage.size(); ++lane) {
                    if (!changed[lane]) continue;
                    const auto& old = previous[lane];
                    map_tile(queue.Get(), data[old.resource].Get(), old.tile, nullptr, 0);
                    ++map_calls;
                }
            }
            for (UINT lane = 0; lane < stage.size(); ++lane) {
                const auto& access = stage[lane];
                if (!changed[lane]) continue;
                map_tile(queue.Get(), data[access.resource].Get(), access.tile, heap.Get(), lane);
                ++map_calls;
            }
        }
        ID3D12CommandList* submission[]{list.Get()};
        queue->ExecuteCommandLists(1, submission);
#ifdef VUMA_TEST_UNSIGNALED_FENCE
        if (interactive && pass == 1) {
            WaitForSingleObject(event.value, 25);
            abort_submission("Sparse worker stopped without signaling its stage fence");
        }
#endif
        if (FAILED(queue->Signal(fence.Get(), target)) ||
            WaitForSingleObject(event.value, 15000) != WAIT_OBJECT_0)
            abort_submission("Shared-pool fence did not signal");
        completed = fence->GetCompletedValue();
        if (completed != target || FAILED(device->GetDeviceRemovedReason()))
            abort_submission("Shared-pool fence did not confirm completion");

        check(readback->Map(0, &payload, &mapped), "Map readback");
        const auto* read = static_cast<const unsigned char*>(mapped);
        Payloads payloads(slots);
        for (UINT lane = 0; lane < slots; ++lane)
            std::memcpy(payloads[lane].data(), read + lane * Payload, Payload);
        readback->Unmap(0, &empty);
        const auto stage_maps = map_calls - previous_map_calls;
        if (interactive) {
            if (hardware.debug_layer) validate_debug_messages(device.Get());
            if (std::printf("VUMA-SPARSE-NEXT/1 %llu %u\n", completed, stage_maps) < 0 ||
                std::fwrite(payloads.data(), sizeof(Bytes), payloads.size(), stdout) != payloads.size() ||
                std::fflush(stdout) != 0)
                throw std::runtime_error("Cannot report sparse stage completion");
        } else {
            output[pass] = payloads;
            receipts.emplace_back(completed, stage_maps);
        }
        previous = stage;
    }
    if (interactive) {
        if (std::fgetc(stdin) != EOF || std::ferror(stdin))
            throw std::runtime_error("Sparse session exceeded stage capacity");
        return;
    }
    if (hardware.debug_layer) validate_debug_messages(device.Get());
    const auto written = session
        ? std::printf("VUMA-SPARSE-SESSION/2\n%s\n%s %u %llu %u %llu\n", adapter, mode,
                      unsigned(hardware.debug_layer), completed, map_calls, allocated)
        : std::printf("VUMA-SPARSE/1\n%s\n%s %u 1 %llu %u %llu\n", adapter, mode,
                      unsigned(hardware.debug_layer), completed, map_calls, allocated);
    if (written < 0) throw std::runtime_error("Cannot report sparse completion");
    if (session) {
        for (const auto& [fence_value, mappings] : receipts) {
            if (std::printf("%llu %u\n", fence_value, mappings) < 0)
                throw std::runtime_error("Cannot report sparse stage completion");
        }
    }
    for (const auto& payloads : output) {
        if (std::fwrite(payloads.data(), sizeof(Bytes), payloads.size(), stdout) != payloads.size())
            throw std::runtime_error("Cannot write sparse completion");
    }
    if (std::fflush(stdout) != 0) throw std::runtime_error("Cannot flush sparse completion");
}

int wmain(int argc, wchar_t** argv) {
    try {
        if (argc != 5 && argc != 3) throw std::runtime_error("Expected mode and a sparse plan");
        const std::wstring_view plan = argv[2];
        PoolShape shape{};
        if (argc == 5 && plan == L"--pool") {
            shape = {pool_count(argv[3]), pool_count(argv[4]), true, true};
            if (shape.slots > shape.resources * Tiles)
                throw std::runtime_error("Sparse pool has more slots than virtual tiles");
        } else if (argc == 3) {
            shape = {3, 2, true, plan == L"--interactive"};
        }
        const std::wstring_view mode = argv[1];
        if (mode != L"--auto" && mode != L"--committed") throw std::runtime_error("Invalid mode");
        if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0)
            throw std::runtime_error("Cannot configure the worker pipes");
        std::vector<Stage> stages;
        std::vector<Payloads> input;
        if (shape.session && !shape.interactive) {
            if (plan.size() < 12 || plan.size() > 96 || plan.size() % 6 != 0)
                throw std::runtime_error("Invalid stage count");
            for (size_t offset = 0; offset < plan.size(); offset += 6) {
                stages.push_back(parse_stage(plan.substr(offset, 6), shape));
            }
            input.resize(stages.size(), Payloads(shape.slots));
            for (auto& payloads : input) {
                if (std::fread(payloads.data(), sizeof(Bytes), payloads.size(), stdin) != payloads.size())
                    throw std::runtime_error("Invalid sparse input");
            }
        } else if (!shape.interactive) {
            std::array<UINT, 3> tiles{};
            for (unsigned i = 0; i < tiles.size(); ++i) {
                const std::wstring_view text = argv[i + 2];
                if (text.size() != 1 || text[0] < L'0' || text[0] >= L'0' + Tiles)
                    throw std::runtime_error("Invalid tile");
                tiles[i] = static_cast<UINT>(text[0] - L'0');
            }
            if (tiles[0] == tiles[2]) throw std::runtime_error("Expected a different remapped tile");
            stages = {Stage{{0, tiles[0], true}, {1, tiles[1], true}},
                      Stage{{0, tiles[2], true}, {1, tiles[1], false}}};
            std::array<Bytes, 3> legacy{};
            if (std::fread(legacy.data(), sizeof(Bytes), legacy.size(), stdin) != legacy.size())
                throw std::runtime_error("Invalid sparse input");
            input = {Payloads{legacy[0], legacy[1]}, Payloads{legacy[2], Bytes{}}};
        }
        if (!shape.interactive && (std::fgetc(stdin) != EOF || std::ferror(stdin)))
            throw std::runtime_error("Unexpected sparse input");
        for (size_t index = 0; index < stages.size(); ++index)
            validate_stage(stages[index], index ? &stages[index - 1] : nullptr);
        const auto hardware = select_hardware();
        D3D12_FEATURE_DATA_D3D12_OPTIONS options{};
        check(hardware.device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, &options, sizeof(options)),
              "Check tiled resources");
        run(hardware, mode == L"--auto" && options.TiledResourcesTier >= D3D12_TILED_RESOURCES_TIER_1,
            shape, stages, input);
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
