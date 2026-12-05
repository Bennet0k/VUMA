// SPDX-License-Identifier: MPL-2.0

#include "../../crates/vuma-adapter/include/vuma_adapter.h"
#include "../../crates/vuma-d3d12/native/direct_batch.hpp"
#include <array>
#include <cstdio>
#include <cstring>
#include <string>
#include <string_view>

constexpr UINT texture_side = 4;
constexpr UINT upload_bytes = D3D12_TEXTURE_DATA_PITCH_ALIGNMENT * texture_side;

class AdapterModule {
public:
    explicit AdapterModule(const wchar_t* path) : module(LoadLibraryW(path)) {
        if (!module) throw std::runtime_error("Load VUMA adapter");
    }
    ~AdapterModule() { FreeLibrary(module); }
    AdapterModule(const AdapterModule&) = delete;
    AdapterModule& operator=(const AdapterModule&) = delete;

    template <class Function>
    Function load(const char* name) const {
        const auto symbol = GetProcAddress(module, name);
        if (!symbol) throw std::runtime_error(name);
        Function result{};
        static_assert(sizeof(result) == sizeof(symbol));
        std::memcpy(&result, &symbol, sizeof(result));
        return result;
    }

private:
    HMODULE module;
};

template <class Object>
static ComPtr<Object> import_object(ID3D12Device* device, const wchar_t* name) {
    HANDLE handle = nullptr;
    check(device->OpenSharedHandleByName(name, GENERIC_ALL, &handle), "Open VUMA object name");
    ComPtr<Object> object;
    const auto status = device->OpenSharedHandle(handle, IID_PPV_ARGS(&object));
    CloseHandle(handle);
    check(status, "Import VUMA object");
    return object;
}

static D3D12_RESOURCE_DESC texture_description() {
    D3D12_RESOURCE_DESC desc{};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    desc.Width = desc.Height = texture_side;
    desc.DepthOrArraySize = desc.MipLevels = 1;
    desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    desc.SampleDesc.Count = 1;
    return desc;
}

static bool round_trip_texture(const Hardware& hardware, ID3D12Resource* copy_buffer, ID3D12Resource* texture) {
    auto* device = hardware.device.Get();
    const auto texture_shape = texture->GetDesc();
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT footprint{};
    UINT rows = 0;
    UINT64 row_bytes = 0, staging_bytes = 0;
    device->GetCopyableFootprints(&texture_shape, 0, 1, 0, &footprint, &rows, &row_bytes, &staging_bytes);
    constexpr size_t pixel_row_bytes = texture_side * 4;
    if (rows != texture_side || row_bytes != pixel_row_bytes || staging_bytes > upload_bytes ||
        footprint.Offset != 0 || footprint.Footprint.RowPitch < pixel_row_bytes ||
        UINT64{rows - 1} * footprint.Footprint.RowPitch + row_bytes > staging_bytes)
        throw std::runtime_error("Unexpected RGBA8 copy footprint");

    std::array<std::array<uint8_t, pixel_row_bytes>, texture_side> expected{};
    for (size_t y = 0; y < expected.size(); ++y)
        for (size_t x = 0; x < expected[y].size(); ++x)
            expected[y][x] = static_cast<uint8_t>(y * 41 + x * 7);
    const auto upload = buffer(device, D3D12_HEAP_TYPE_UPLOAD,
        D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_RESOURCE_FLAG_NONE, upload_bytes);
    const auto readback = buffer(device, D3D12_HEAP_TYPE_READBACK,
        D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE, staging_bytes);
    const D3D12_RANGE empty{0, 0}, written{0, upload_bytes};
    void* mapped = nullptr;
    check(upload->Map(0, &empty, &mapped), "Map texture upload");
    std::memset(mapped, 0, upload_bytes);
    for (size_t row = 0; row < expected.size(); ++row) {
        auto* start = static_cast<uint8_t*>(mapped) + row * footprint.Footprint.RowPitch;
        std::memcpy(start, expected[row].data(), pixel_row_bytes);
    }
    upload->Unmap(0, &written);

    DirectBatch queue(device);
    auto* list = queue.commands();
    transition(list, copy_buffer, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
    list->CopyBufferRegion(copy_buffer, 0, upload.Get(), 0, upload_bytes);
    transition(list, copy_buffer, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON);
    queue.finish();

    queue.reopen();
    D3D12_TEXTURE_COPY_LOCATION source{};
    source.pResource = copy_buffer;
    source.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
    source.PlacedFootprint = footprint;
    D3D12_TEXTURE_COPY_LOCATION destination{};
    destination.pResource = texture;
    destination.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
    transition(list, copy_buffer, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
    transition(list, texture, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
    list->CopyTextureRegion(&destination, 0, 0, 0, &source, nullptr);
    transition(list, texture, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE);
    auto readback_location = source;
    readback_location.pResource = readback.Get();
    list->CopyTextureRegion(&readback_location, 0, 0, 0, &destination, nullptr);
    transition(list, texture, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
    transition(list, copy_buffer, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
    queue.finish();
    if (hardware.debug_layer) validate_debug_messages(device);

    const D3D12_RANGE read_range{0, static_cast<SIZE_T>(staging_bytes)};
    check(readback->Map(0, &read_range, &mapped), "Map texture readback");
    bool matches = true;
    for (size_t row = 0; row < expected.size() && matches; ++row) {
        const auto* start = static_cast<const uint8_t*>(mapped) + row * footprint.Footprint.RowPitch;
        matches = std::memcmp(start, expected[row].data(), pixel_row_bytes) == 0;
    }
    readback->Unmap(0, &empty);
    return matches;
}

static void signal_retirement(const Hardware& hardware, const std::wstring& name) {
    const auto done = import_object<ID3D12Fence>(hardware.device.Get(), name.c_str());
    check(done->Signal(1), "Confirm VUMA heap retirement");
}

static bool use_placed_resources(const Hardware& hardware, const std::wstring& buffer_heap_name,
                                 const std::wstring& texture_heap_name,
                                 const std::array<uint64_t, 2>& offsets) {
    auto* device = hardware.device.Get();
    const auto buffer_heap = import_object<ID3D12Heap>(device, buffer_heap_name.c_str());
    const auto texture_heap = texture_heap_name == buffer_heap_name ? buffer_heap :
        import_object<ID3D12Heap>(device, texture_heap_name.c_str());
    const auto buffer_shape = buffer_desc(upload_bytes, D3D12_RESOURCE_FLAG_NONE);
    const auto texture_shape = texture_description();
    ComPtr<ID3D12Resource> placed_buffer, placed_texture;
    check(device->CreatePlacedResource(buffer_heap.Get(), offsets[0], &buffer_shape,
          D3D12_RESOURCE_STATE_COMMON, nullptr, IID_PPV_ARGS(&placed_buffer)), "Place buffer");
    check(device->CreatePlacedResource(texture_heap.Get(), offsets[1], &texture_shape,
          D3D12_RESOURCE_STATE_COMMON, nullptr, IID_PPV_ARGS(&placed_texture)), "Place texture");
    return round_trip_texture(hardware, placed_buffer.Get(), placed_texture.Get());
}

static bool use_runtime_allocations(const Hardware& hardware) {
    auto* device = hardware.device.Get();
    const auto copy_buffer = buffer(device, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON,
                                   D3D12_RESOURCE_FLAG_NONE, upload_bytes);
    D3D12_HEAP_PROPERTIES heap{};
    heap.Type = D3D12_HEAP_TYPE_DEFAULT;
    heap.CreationNodeMask = heap.VisibleNodeMask = 1;
    const auto desc = texture_description();
    ComPtr<ID3D12Resource> texture;
    check(device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc,
          D3D12_RESOURCE_STATE_COMMON, nullptr, IID_PPV_ARGS(&texture)), "Allocate fallback texture");
    return round_trip_texture(hardware, copy_buffer.Get(), texture.Get());
}

static void require_status(uint32_t status, const char* operation) {
    if (status == VUMA_OK) return;
    throw std::runtime_error(std::string(operation) + " (status " + std::to_string(status) + ")");
}

static vuma_shared_name name_view(const std::string& value) {
    return {reinterpret_cast<const uint8_t*>(value.data()), value.size()};
}

static bool run_reusable_buffers(const Hardware& hardware, const AdapterModule& adapter,
                                 uint64_t pool, const vuma_shared_heap_request& request,
                                 const std::wstring& heap_name, const std::wstring& done_name) {
    const auto open = adapter.load<decltype(&vuma_adapter_shared_buffer_arena_open_reusable)>(
        "vuma_adapter_shared_buffer_arena_open_reusable");
    const auto place = adapter.load<decltype(&vuma_adapter_shared_buffer_arena_place_tracked)>(
        "vuma_adapter_shared_buffer_arena_place_tracked");
    const auto release = adapter.load<decltype(&vuma_adapter_shared_buffer_arena_release)>(
        "vuma_adapter_shared_buffer_arena_release");
    const auto reserve = adapter.load<decltype(&vuma_adapter_shared_buffer_arena_reserve_fence)>(
        "vuma_adapter_shared_buffer_arena_reserve_fence");
    const auto defer_release = adapter.load<decltype(&vuma_adapter_shared_buffer_arena_defer_release)>(
        "vuma_adapter_shared_buffer_arena_defer_release");
    const auto collect = adapter.load<decltype(&vuma_adapter_shared_buffer_arena_collect)>(
        "vuma_adapter_shared_buffer_arena_collect");
    const auto close = adapter.load<decltype(&vuma_adapter_shared_heap_close)>("vuma_adapter_shared_heap_close");
    constexpr uint64_t capacity = D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT;
    constexpr SIZE_T width = 4096;
    uint64_t arena = 0;
    require_status(open(pool, &request, capacity, &arena), "Open reusable VUMA buffer heap");
    bool matches = true;
    try {
        auto* device = hardware.device.Get();
        const auto done = import_object<ID3D12Fence>(device, done_name.c_str());
        {
            const auto heap = import_object<ID3D12Heap>(device, heap_name.c_str());
            const auto upload = buffer(device, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                                       D3D12_RESOURCE_FLAG_NONE, width);
            const auto readback = buffer(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                                         D3D12_RESOURCE_FLAG_NONE, width);
            DirectBatch queue(device);
            vuma_arena_buffer previous{};
            uint64_t previous_fence = 0;
            for (unsigned submission = 0; submission < 2; ++submission) {
                vuma_arena_buffer range{};
                require_status(place(arena, width, &range), "Place tracked VUMA buffer");
                if (submission != 0) {
                    if (range.offset != previous.offset || range.id == previous.id ||
                        release(arena, previous, previous_fence) != VUMA_INVALID_ARGUMENT)
                        throw std::runtime_error("VUMA did not isolate the reused range from its old token");
                    queue.reopen();
                }
                uint64_t fence = 0;
                require_status(reserve(arena, range, &fence), "Reserve VUMA buffer fence");
                if (fence <= previous_fence) throw std::runtime_error("VUMA fence failed to increase");
                if (release(arena, range, fence) != VUMA_BUSY)
                    throw std::runtime_error("VUMA released the range before the final GPU signal");
                const int pattern = submission == 0 ? 0x37 : 0xA6;
                const D3D12_RANGE empty{0, 0}, span{0, width};
                void* mapped = nullptr;
                check(upload->Map(0, &empty, &mapped), "Map reusable buffer upload");
                std::memset(mapped, pattern, width);
                upload->Unmap(0, &span);
                {
                    const auto desc = buffer_desc(width, D3D12_RESOURCE_FLAG_NONE);
                    ComPtr<ID3D12Resource> target;
                    check(device->CreatePlacedResource(heap.Get(), range.offset, &desc,
                        D3D12_RESOURCE_STATE_COMMON, nullptr, IID_PPV_ARGS(&target)), "Create arena buffer");
                    auto* list = queue.commands();
                    D3D12_RESOURCE_BARRIER alias{};
                    alias.Type = D3D12_RESOURCE_BARRIER_TYPE_ALIASING;
                    alias.Aliasing.pResourceAfter = target.Get();
                    list->ResourceBarrier(1, &alias);
                    transition(list, target.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
                    list->CopyBufferRegion(target.Get(), 0, upload.Get(), 0, width);
                    transition(list, target.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE);
                    list->CopyBufferRegion(readback.Get(), 0, target.Get(), 0, width);
                    transition(list, target.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
                    queue.finish();
                }
                std::array<uint8_t, width> expected{};
                expected.fill(static_cast<uint8_t>(pattern));
                check(readback->Map(0, &span, &mapped), "Map reusable buffer readback");
                matches = (std::memcmp(mapped, expected.data(), width) == 0) && matches;
                readback->Unmap(0, &empty);
                check(done->Signal(fence), "Signal completed VUMA buffer use");
                require_status(defer_release(arena, range), "Queue tracked VUMA range for return");
                if (submission != 0) {
                    uint64_t collected = 0;
                    require_status(collect(arena, &collected), "Collect final VUMA range");
                    if (collected != 1) throw std::runtime_error("VUMA did not return the completed range");
                }
                previous = range;
                previous_fence = fence;
            }
            if (hardware.debug_layer) validate_debug_messages(device);
        }
        check(done->Signal(VUMA_BUFFER_ARENA_FINAL_FENCE), "Signal whole VUMA arena retirement");
    } catch (...) {
        close(arena);
        throw;
    }
    require_status(close(arena), "Retire reusable VUMA heap");
    return matches;
}

int wmain(int argc, wchar_t** argv) {
    try {
        const bool allow_fallback = argc == 4 && std::wstring_view(argv[3]) == L"--allow-fallback";
        const bool reuse_buffer = argc == 4 && std::wstring_view(argv[3]) == L"--reuse-buffer";
        if (argc != 3 && !allow_fallback && !reuse_buffer)
            throw std::runtime_error("Usage: packed-heap-bridge ADAPTER_DLL SHARED_WORKER [--allow-fallback | --reuse-buffer]");
        const AdapterModule adapter(argv[1]);
        const auto abi = adapter.load<decltype(&vuma_adapter_abi_version)>("vuma_adapter_abi_version");
        if (abi() != 1) throw std::runtime_error("Expected VUMA adapter ABI 1");
        const auto pool_open = adapter.load<decltype(&vuma_adapter_shared_pool_open)>("vuma_adapter_shared_pool_open");
        const auto pool_close = adapter.load<decltype(&vuma_adapter_shared_pool_close)>("vuma_adapter_shared_pool_close");
        const auto pool_budget = adapter.load<decltype(&vuma_adapter_shared_pool_budget)>("vuma_adapter_shared_pool_budget");
        const auto open = adapter.load<decltype(&vuma_adapter_shared_packed_mixed_heap_open)>(
            "vuma_adapter_shared_packed_mixed_heap_open");
        const auto close = adapter.load<decltype(&vuma_adapter_shared_heap_close)>("vuma_adapter_shared_heap_close");
        const auto hardware = select_hardware();
        std::array<char, 32769> path{};
        const int length = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, argv[2], -1,
                                              path.data(), static_cast<int>(path.size()), nullptr, nullptr);
        if (length <= 1) throw std::runtime_error("Encode shared worker path");
        const std::string worker(path.data(), static_cast<size_t>(length - 1));
        const auto suffix = std::to_string(GetCurrentProcessId());
        const auto heap_name = "VumaPackedHeap-" + suffix;
        const auto done_name = "VumaPackedDone-" + suffix;
        const auto texture_heap_name = heap_name + "-Texture";
        const auto texture_done_name = done_name + "-Texture";
        const std::wstring heap_wide(heap_name.begin(), heap_name.end());
        const std::wstring done_wide(done_name.begin(), done_name.end());
        const std::wstring texture_heap_wide(texture_heap_name.begin(), texture_heap_name.end());
        const std::wstring texture_done_wide(texture_done_name.begin(), texture_done_name.end());
        constexpr uint64_t cap = 1024 * 1024;
        const vuma_placed_buffer buffer_request{0, upload_bytes};
        const vuma_placed_rgba8_texture texture_request{0, texture_side, texture_side};
        const vuma_shared_mixed_heap_request request{
            {name_view(worker), name_view(heap_name), name_view(done_name), &buffer_request, 1, cap},
            &texture_request, 1
        };
        uint64_t pool = 0, handle = 0, bytes = 0, texture_handle = 0, texture_bytes = 0;
        std::array<uint64_t, 2> offsets{};
        require_status(pool_open(cap, &pool), "Open VUMA pool");
        if (reuse_buffer) {
            const vuma_shared_heap_request arena_request{
                name_view(worker), name_view(heap_name), name_view(done_name), nullptr, 0, cap
            };
            const bool matches = run_reusable_buffers(hardware, adapter, pool, arena_request, heap_wide, done_wide);
            require_status(pool_close(pool), "Close VUMA pool");
            if (!matches) throw std::runtime_error("VUMA reusable buffer readback mismatch");
            std::puts("Verified two buffers through one reusable VUMA range");
            return 0;
        }
        bool matches;
        try {
            auto admission = open(pool, &request, &handle, &bytes, offsets.data(), offsets.size());
            if (admission == VUMA_UNSUPPORTED) {
                auto buffer_only = request;
                buffer_only.textures = nullptr;
                buffer_only.texture_count = 0;
                admission = open(pool, &buffer_only, &handle, &bytes, &offsets[0], 1);
                if (admission == VUMA_OK) {
                    const vuma_shared_mixed_heap_request texture_only{
                        {name_view(worker), name_view(texture_heap_name), name_view(texture_done_name),
                         nullptr, 0, cap}, &texture_request, 1
                    };
                    admission = open(pool, &texture_only, &texture_handle, &texture_bytes, &offsets[1], 1);
                    if (admission != VUMA_OK) {
                        signal_retirement(hardware, done_wide);
                        const auto retired = close(handle);
                        handle = 0;
                        require_status(retired, "Retire unused VUMA buffer heap");
                    }
                }
            }
            if (allow_fallback && (admission == VUMA_UNSUPPORTED || admission == VUMA_BUDGET_DENIED)) {
                require_status(pool_close(pool), "Close unused VUMA pool");
                pool = 0;
                if (!use_runtime_allocations(hardware)) throw std::runtime_error("Fallback texture readback mismatch");
                std::printf("Verified texture using runtime allocations after VUMA admission status %u\n", admission);
                return 0;
            }
            require_status(admission, "Open packed heap");
            matches = use_placed_resources(hardware, heap_wide, texture_handle ? texture_heap_wide : heap_wide, offsets);
            signal_retirement(hardware, done_wide);
            if (texture_handle) signal_retirement(hardware, texture_done_wide);
        } catch (...) {
            if (handle) close(handle);
            if (texture_handle) close(texture_handle);
            if (pool) pool_close(pool);
            throw;
        }
        const auto retired = close(handle);
        const auto retired_texture = texture_handle ? close(texture_handle) : VUMA_OK;
        require_status(retired, "Retire packed heap");
        require_status(retired_texture, "Retire texture heap");
        vuma_shared_pool_budget_receipt budget{};
        require_status(pool_budget(pool, &budget), "Read VUMA pool budget");
        require_status(pool_close(pool), "Close VUMA pool");
        if (!matches) throw std::runtime_error("VUMA texture readback mismatch");
        std::printf("Verified RGBA8 texture using %u VUMA heap(s) totaling %llu bytes\n",
                    texture_handle ? 2u : 1u, bytes + texture_bytes);
        std::printf("VUMA budget after retirement: %llu of %llu bytes available\n",
                    budget.available, budget.cap);
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
