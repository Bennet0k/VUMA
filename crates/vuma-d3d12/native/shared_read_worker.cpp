// SPDX-License-Identifier: MPL-2.0

#include "direct_batch.hpp"
#include <fcntl.h>
#include <io.h>
#include <string_view>

struct SharedHandle {
    HANDLE value{};
    ~SharedHandle() { if (value) CloseHandle(value); }
};

template <typename T>
static ComPtr<T> open_shared(ID3D12Device* device, const wchar_t* name) {
    SharedHandle handle;
    check(device->OpenSharedHandleByName(name, GENERIC_ALL, &handle.value), "Open named D3D12 handle");
    ComPtr<T> result;
    check(device->OpenSharedHandle(handle.value, IID_PPV_ARGS(&result)), "Open shared D3D12 object");
    return result;
}

static UINT64 fence_value(std::wstring_view value) {
    if (value.empty()) throw std::runtime_error("Missing owner fence value");
    UINT64 result = 0;
    for (const wchar_t digit : value) {
        if (digit < L'0' || digit > L'9' || result > (UINT64_MAX - UINT64(digit - L'0')) / 10)
            throw std::runtime_error("Invalid owner fence value");
        result = result * 10 + UINT64(digit - L'0');
    }
    if (!result || result == UINT64_MAX) throw std::runtime_error("Invalid owner fence value");
    return result;
}

int wmain(int argc, wchar_t** argv) {
    try {
        if (argc != 4) throw std::runtime_error("Expected resource name, fence name and ready value");
        const auto ready = fence_value(argv[3]);
        if (_setmode(_fileno(stdout), _O_BINARY) < 0) throw std::runtime_error("Set stdout binary");
        const auto hardware = select_hardware();
        const auto& device = hardware.device;
        const auto fence = open_shared<ID3D12Fence>(device.Get(), argv[2]);
        auto completed = fence->GetCompletedValue();
        const auto started = GetTickCount64();
        while (completed < ready) {
            if (GetTickCount64() - started >= 250) {
                if (std::printf("VUMA-SHARED-READ/1\nnot-ready\n") < 0 || std::fflush(stdout) != 0)
                    throw std::runtime_error("Report owner timeout");
                return 0;
            }
            Sleep(1);
            completed = fence->GetCompletedValue();
        }
        if (completed < ready || completed == UINT64_MAX) throw std::runtime_error("Invalid owner fence completion");
        const auto source = open_shared<ID3D12Resource>(device.Get(), argv[1]);
        const auto desc = source->GetDesc();
        if (desc.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER || desc.Width != Payload)
            throw std::runtime_error("Unsupported shared resource shape");

        const auto destination = buffer(device.Get(), D3D12_HEAP_TYPE_READBACK,
                                        D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE);
        DirectBatch batch(device.Get());
        auto* list = batch.commands();
        transition(list, source.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
        list->CopyBufferRegion(destination.Get(), 0, source.Get(), 0, Payload);
        transition(list, source.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
        batch.finish();
        const D3D12_RANGE span{0, Payload}, empty{0, 0};
        void* mapped = nullptr;
        check(destination->Map(0, &span, &mapped), "Map shared readback");
        Bytes bytes{};
        std::memcpy(bytes.data(), mapped, bytes.size());
        destination->Unmap(0, &empty);
        if (hardware.debug_layer) validate_debug_messages(device.Get());
        if (std::printf("VUMA-SHARED-READ/1\n%u %llu %llu\n", unsigned(hardware.debug_layer),
                        completed, batch.last_fence()) < 0 ||
            std::fwrite(bytes.data(), 1, bytes.size(), stdout) != bytes.size() || std::fflush(stdout) != 0)
            throw std::runtime_error("Report shared readback");
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
