// SPDX-License-Identifier: MPL-2.0

#include "../../crates/vuma-adapter/include/vuma_adapter.h"
#include "../../crates/vuma-d3d12/native/direct_batch.hpp"
#include <array>
#include <cstdio>
#include <cstring>
#include <string>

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

static void use_placed_resources(ID3D12Device* device, const wchar_t* heap_name,
                                 const wchar_t* done_name, const std::array<uint64_t, 2>& offsets,
                                 bool hardware_debug) {
    const auto done = import_object<ID3D12Fence>(device, done_name);
    {
        const auto heap = import_object<ID3D12Heap>(device, heap_name);
        const auto buffer_shape = buffer_desc(upload_bytes, D3D12_RESOURCE_FLAG_NONE);
        D3D12_RESOURCE_DESC texture_shape{};
        texture_shape.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
        texture_shape.Width = texture_shape.Height = texture_side;
        texture_shape.DepthOrArraySize = texture_shape.MipLevels = 1;
        texture_shape.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
        texture_shape.SampleDesc.Count = 1;
        ComPtr<ID3D12Resource> placed_buffer, placed_texture;
        check(device->CreatePlacedResource(heap.Get(), offsets[0], &buffer_shape,
              D3D12_RESOURCE_STATE_COMMON, nullptr, IID_PPV_ARGS(&placed_buffer)), "Place buffer");
        check(device->CreatePlacedResource(heap.Get(), offsets[1], &texture_shape,
              D3D12_RESOURCE_STATE_COMMON, nullptr, IID_PPV_ARGS(&placed_texture)), "Place texture");

        const auto upload = buffer(device, D3D12_HEAP_TYPE_UPLOAD,
            D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_RESOURCE_FLAG_NONE, buffer_shape.Width);
        const D3D12_RANGE empty{0, 0}, written{0, upload_bytes};
        void* mapped = nullptr;
        check(upload->Map(0, &empty, &mapped), "Map texture upload");
        std::memset(mapped, 0x7f, upload_bytes);
        upload->Unmap(0, &written);

        DirectBatch queue(device);
        auto* list = queue.commands();
        transition(list, placed_buffer.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        list->CopyBufferRegion(placed_buffer.Get(), 0, upload.Get(), 0, buffer_shape.Width);
        transition(list, placed_buffer.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON);
        queue.finish();

        queue.reopen();
        D3D12_TEXTURE_COPY_LOCATION source{};
        source.pResource = placed_buffer.Get();
        source.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        device->GetCopyableFootprints(&texture_shape, 0, 1, 0,
                                     &source.PlacedFootprint, nullptr, nullptr, nullptr);
        D3D12_TEXTURE_COPY_LOCATION destination{};
        destination.pResource = placed_texture.Get();
        destination.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        transition(list, placed_buffer.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
        transition(list, placed_texture.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        list->CopyTextureRegion(&destination, 0, 0, 0, &source, nullptr);
        transition(list, placed_texture.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON);
        transition(list, placed_buffer.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
        queue.finish();
        if (hardware_debug) validate_debug_messages(device);
    }
    check(done->Signal(1), "Confirm VUMA heap retirement");
}

static void require_status(uint32_t status, const char* operation) {
    if (status == VUMA_OK) return;
    throw std::runtime_error(std::string(operation) + " (status " + std::to_string(status) + ")");
}

static vuma_shared_name name_view(const std::string& value) {
    return {reinterpret_cast<const uint8_t*>(value.data()), value.size()};
}

int wmain(int argc, wchar_t** argv) {
    try {
        if (argc != 3) throw std::runtime_error("Usage: packed-heap-bridge ADAPTER_DLL SHARED_WORKER");
        const AdapterModule adapter(argv[1]);
        const auto abi = adapter.load<decltype(&vuma_adapter_abi_version)>("vuma_adapter_abi_version");
        if (abi() != 1) throw std::runtime_error("Expected VUMA adapter ABI 1");
        const auto pool_open = adapter.load<decltype(&vuma_adapter_shared_pool_open)>("vuma_adapter_shared_pool_open");
        const auto pool_close = adapter.load<decltype(&vuma_adapter_shared_pool_close)>("vuma_adapter_shared_pool_close");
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
        const std::wstring heap_wide(heap_name.begin(), heap_name.end());
        const std::wstring done_wide(done_name.begin(), done_name.end());
        constexpr uint64_t cap = 1024 * 1024;
        const vuma_placed_buffer buffer_request{0, upload_bytes};
        const vuma_placed_rgba8_texture texture_request{0, texture_side, texture_side};
        const vuma_shared_mixed_heap_request request{
            {name_view(worker), name_view(heap_name), name_view(done_name), &buffer_request, 1, cap},
            &texture_request, 1
        };
        uint64_t pool = 0, handle = 0, bytes = 0;
        std::array<uint64_t, 2> offsets{};
        require_status(pool_open(cap, &pool), "Open VUMA pool");
        try {
            require_status(open(pool, &request, &handle, &bytes, offsets.data(), offsets.size()), "Open packed heap");
            use_placed_resources(hardware.device.Get(), heap_wide.c_str(), done_wide.c_str(), offsets,
                                 hardware.debug_layer);
        } catch (...) {
            if (handle) close(handle);
            pool_close(pool);
            throw;
        }
        require_status(close(handle), "Retire packed heap");
        require_status(pool_close(pool), "Close VUMA pool");
        std::printf("Placed one buffer and one RGBA8 texture in %llu bytes\n", bytes);
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
