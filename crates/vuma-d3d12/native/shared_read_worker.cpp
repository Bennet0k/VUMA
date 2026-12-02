// SPDX-License-Identifier: MPL-2.0

#include "direct_batch.hpp"
#include "patch_plan.hpp"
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

static void record_read(ID3D12GraphicsCommandList* list, ID3D12Resource* source, ID3D12Resource* destination) {
    transition(list, source, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
    list->CopyBufferRegion(destination, 0, source, 0, Payload);
    transition(list, source, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
}

static Bytes read_bytes(ID3D12Resource* destination) {
    const D3D12_RANGE span{0, Payload}, empty{0, 0};
    void* mapped = nullptr;
    check(destination->Map(0, &span, &mapped), "Map shared readback");
    Bytes bytes{};
    std::memcpy(bytes.data(), mapped, bytes.size());
    destination->Unmap(0, &empty);
    return bytes;
}

static void no_data(const char* protocol, const char* status) {
    if (std::printf("%s\n%s\n", protocol, status) < 0 || std::fflush(stdout) != 0)
        throw std::runtime_error("Report shared transfer status");
}

int wmain(int argc, wchar_t** argv) {
    try {
        if (argc < 4 || argc > 5 + int(MaxRuns))
            throw std::runtime_error("Expected resource, owner fence, value, optional return fence and byte ranges");
        const bool write = argc >= 5;
        const bool patch = argc > 5;
        const char* protocol = patch ? "VUMA-SHARED-PATCH/1" : (write ? "VUMA-SHARED-WRITE/1" : "VUMA-SHARED-READ/1");
        const auto ready = fence_value(argv[3]);
        PatchPlan plan;
        if (patch) {
            for (int i = 5; i < argc; ++i) plan.add(std::wstring_view(argv[i]));
        } else if (write) {
            plan.runs.push_back({0, Payload});
            plan.bytes = Payload;
        }
        Bytes expected{}, upload_bytes{};
        if (write && (_setmode(_fileno(stdin), _O_BINARY) < 0 ||
            std::fread(expected.data(), 1, expected.size(), stdin) != expected.size() ||
            std::fread(upload_bytes.data(), 1, plan.bytes, stdin) != plan.bytes ||
            std::fgetc(stdin) != EOF || std::ferror(stdin)))
            throw std::runtime_error("Invalid shared update payload");
        if (_setmode(_fileno(stdout), _O_BINARY) < 0) throw std::runtime_error("Set stdout binary");
        const auto hardware = select_hardware();
        const auto& device = hardware.device;
        const auto fence = open_shared<ID3D12Fence>(device.Get(), argv[2]);
        auto completed = fence->GetCompletedValue();
        const auto started = GetTickCount64();
        while (completed < ready) {
            if (GetTickCount64() - started >= 250) {
                no_data(protocol, "not-ready");
                return 0;
            }
            Sleep(1);
            completed = fence->GetCompletedValue();
        }
        if (completed < ready || completed == UINT64_MAX) throw std::runtime_error("Invalid owner fence completion");
        ComPtr<ID3D12Fence> returned;
        if (write) {
            if (completed != ready || std::wstring_view(argv[2]) == argv[4])
                throw std::runtime_error("Invalid shared write handoff");
            returned = open_shared<ID3D12Fence>(device.Get(), argv[4]);
            if (returned->GetCompletedValue() >= ready)
                throw std::runtime_error("Return fence already reached this handoff");
        }
        const auto source = open_shared<ID3D12Resource>(device.Get(), argv[1]);
        const auto desc = source->GetDesc();
        if (desc.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER || desc.Width != Payload)
            throw std::runtime_error("Unsupported shared resource shape");

        const auto destination = buffer(device.Get(), D3D12_HEAP_TYPE_READBACK,
                                        D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE);
        DirectBatch batch(device.Get());
        record_read(batch.commands(), source.Get(), destination.Get());
        batch.finish();
        auto bytes = read_bytes(destination.Get());
        if (hardware.debug_layer) validate_debug_messages(device.Get());
        if (write && bytes != expected) {
            no_data(protocol, "mismatch");
            return 0;
        }
        if (write) {
            const auto upload = buffer(device.Get(), D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                                       D3D12_RESOURCE_FLAG_NONE);
            const D3D12_RANGE span{0, plan.bytes}, empty{0, 0};
            void* ptr = nullptr;
            check(upload->Map(0, &empty, &ptr), "Map shared replacement");
            std::memcpy(ptr, upload_bytes.data(), plan.bytes);
            upload->Unmap(0, &span);

            batch.reopen();
            auto* list = batch.commands();
            transition(list, source.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
            auto replacement = bytes;
            UINT offset = 0;
            for (const auto& range : plan.runs) {
                list->CopyBufferRegion(source.Get(), range.start, upload.Get(), offset, range.length);
                std::memcpy(replacement.data() + range.start, upload_bytes.data() + offset, range.length);
                offset += range.length;
            }
            transition(list, source.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON);
            record_read(list, source.Get(), destination.Get());
            batch.finish();
            bytes = read_bytes(destination.Get());
            if (bytes != replacement) throw std::runtime_error("Shared update failed readback verification");
            if (hardware.debug_layer) validate_debug_messages(device.Get());
            check(returned->Signal(ready), "Publish verified return fence");
        }
        if (std::printf("%s\n%u %llu %llu", protocol, unsigned(hardware.debug_layer),
                        completed, batch.last_fence()) < 0 ||
            (write && std::printf(" %llu", ready) < 0) ||
            (patch && std::printf(" %u %zu", plan.bytes, plan.runs.size()) < 0) || std::putchar('\n') == EOF ||
            std::fwrite(bytes.data(), 1, bytes.size(), stdout) != bytes.size() || std::fflush(stdout) != 0)
            throw std::runtime_error("Report shared readback");
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
