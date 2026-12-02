// SPDX-License-Identifier: MPL-2.0

#include "compute.hpp"
#include <fcntl.h>
#include <io.h>
#include <string_view>

struct Run {
    UINT start;
    UINT length;
};

static UINT parse_number(std::wstring_view text) {
    if (text.empty() || text.size() > 4) throw std::runtime_error("Invalid byte range");
    UINT value = 0;
    for (const auto digit : text) {
        if (digit < L'0' || digit > L'9') throw std::runtime_error("Invalid byte range");
        value = value * 10 + UINT(digit - L'0');
    }
    return value;
}

static void execute(const std::vector<Run>& runs, UINT patch_bytes, const std::vector<unsigned char>& input) {
    const auto hardware = select_hardware();
    const auto& device = hardware.device;
    const auto upload = buffer(device.Get(), D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                               D3D12_RESOURCE_FLAG_NONE, input.size());
    const auto gpu = buffer(device.Get(), D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON,
                            D3D12_RESOURCE_FLAG_NONE);
    const auto readback = buffer(device.Get(), D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                                 D3D12_RESOURCE_FLAG_NONE);
    void* bytes = nullptr;
    const D3D12_RANGE empty{0, 0}, written{0, input.size()}, readable{0, Payload};
    check(upload->Map(0, &empty, &bytes), "Map dirty upload");
    std::memcpy(bytes, input.data(), input.size());
    upload->Unmap(0, &written);

    D3D12_COMMAND_QUEUE_DESC desc{};
    desc.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> list;
    ComPtr<ID3D12Fence> fence;
    check(device->CreateCommandQueue(&desc, IID_PPV_ARGS(&queue)), "Create copy queue");
    check(device->CreateCommandAllocator(desc.Type, IID_PPV_ARGS(&allocator)), "Create allocator");
    check(device->CreateCommandList(0, desc.Type, allocator.Get(), nullptr, IID_PPV_ARGS(&list)), "Create copy list");
    check(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "Create copy fence");
    Handle event;
    if (!event.value) throw std::runtime_error("CreateEvent failed");

    const auto complete = [&](UINT64 value) {
        check(list->Close(), "Close copy list");
        check(fence->SetEventOnCompletion(value, event.value), "Register copy fence");
        ID3D12CommandList* submission[]{list.Get()};
        queue->ExecuteCommandLists(1, submission);
#ifdef VUMA_TEST_UNSIGNALED_FENCE
        if (value == 2) {
            WaitForSingleObject(event.value, 25);
            abort_submission("Dirty-copy worker stopped without signaling its patch fence");
        }
#endif
        if (FAILED(queue->Signal(fence.Get(), value)) || WaitForSingleObject(event.value, 15000) != WAIT_OBJECT_0 ||
            fence->GetCompletedValue() != value || FAILED(device->GetDeviceRemovedReason()))
            abort_submission("Dirty-copy fence did not confirm completion");
    };
    transition(list.Get(), gpu.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
    list->CopyBufferRegion(gpu.Get(), 0, upload.Get(), 0, Payload);
    transition(list.Get(), gpu.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON);
    complete(1);

    check(allocator->Reset(), "Reset completed allocator");
    check(list->Reset(allocator.Get(), nullptr), "Reset completed copy list");
    transition(list.Get(), gpu.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
    UINT source = Payload;
    for (const auto& run : runs) {
        list->CopyBufferRegion(gpu.Get(), run.start, upload.Get(), source, run.length);
        source += run.length;
    }
    transition(list.Get(), gpu.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE);
    list->CopyBufferRegion(readback.Get(), 0, gpu.Get(), 0, Payload);
    complete(2);

    if (hardware.debug_layer) validate_debug_messages(device.Get());
    Bytes output{};
    check(readback->Map(0, &readable, &bytes), "Map dirty readback");
    std::memcpy(output.data(), bytes, output.size());
    readback->Unmap(0, &empty);
    if (std::printf("VUMA-DIRTY-COPY/1\n%u %u %u %zu %llu\n", unsigned(hardware.debug_layer),
                    Payload, patch_bytes, runs.size(), fence->GetCompletedValue()) < 0 ||
        std::fwrite(output.data(), 1, output.size(), stdout) != output.size() || std::fflush(stdout) != 0)
        throw std::runtime_error("Cannot report dirty copy");
}

int wmain(int argc, wchar_t** argv) {
    try {
        if (argc < 2 || argc > 9) throw std::runtime_error("Expected one to eight byte ranges");
        std::vector<Run> runs;
        UINT previous_end = 0, patch_bytes = 0;
        for (int i = 1; i < argc; ++i) {
            const std::wstring_view text = argv[i];
            const auto separator = text.find(L':');
            if (separator == text.npos) throw std::runtime_error("Invalid byte range");
            const auto start = parse_number(text.substr(0, separator));
            const auto length = parse_number(text.substr(separator + 1));
            if (!length || start < previous_end || start + length > Payload)
                throw std::runtime_error("Overlapping or out-of-bounds byte range");
            runs.push_back({start, length});
            previous_end = start + length;
            patch_bytes += length;
        }
        std::vector<unsigned char> input(Payload + patch_bytes);
        if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0 ||
            std::fread(input.data(), 1, input.size(), stdin) != input.size() ||
            std::fgetc(stdin) != EOF || std::ferror(stdin))
            throw std::runtime_error("Invalid dirty-copy payload");
        execute(runs, patch_bytes, input);
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
