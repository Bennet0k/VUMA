// SPDX-License-Identifier: MPL-2.0

#include "../../crates/vuma-d3d12/native/direct_batch.hpp"
#include <fcntl.h>
#include <io.h>
#include <sstream>

template <class T>
static ComPtr<T> import_resource(ID3D12Device* device, const wchar_t* name) {
    HANDLE handle = nullptr;
    check(device->OpenSharedHandleByName(name, GENERIC_ALL, &handle), "Open client handle by name");
    ComPtr<T> value;
    const auto status = device->OpenSharedHandle(handle, IID_PPV_ARGS(&value));
    CloseHandle(handle);
    check(status, "Import client D3D12 object");
    return value;
}

static void record_copy(ID3D12GraphicsCommandList* list, ID3D12Resource* data, ID3D12Resource* target) {
    transition(list, data, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
    list->CopyBufferRegion(target, 0, data, 0, Payload);
    transition(list, data, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
}

static void emit_payload(ID3D12Resource* readback) {
    const D3D12_RANGE span{0, Payload}, empty{0, 0};
    void* bytes = nullptr;
    check(readback->Map(0, &span, &bytes), "Map client payload");
    const auto sent = std::fwrite(bytes, 1, Payload, stdout);
    readback->Unmap(0, &empty);
    if (sent != Payload) throw std::runtime_error("Write client payload");
}

int wmain(int argc, wchar_t** argv) {
    try {
        if (argc != 8 || _setmode(_fileno(stdin), _O_BINARY) < 0 ||
            _setmode(_fileno(stdout), _O_BINARY) < 0)
            throw std::runtime_error("Expected shader and two shared buffer handoffs");
        const auto hardware = select_hardware();
        auto* device = hardware.device.Get();
        const auto pipeline = workload_pipeline(device, argv[1]);
        DirectBatch queue(device);
        const auto before = buffer(device, D3D12_HEAP_TYPE_READBACK,
                                   D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE);
        const auto after = buffer(device, D3D12_HEAP_TYPE_READBACK,
                                  D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE);
        char line[80];
        while (std::fgets(line, sizeof(line), stdin)) {
            std::istringstream request(line);
            unsigned slot = 0;
            UINT64 ready = 0;
            std::string extra;
            if (!(request >> slot >> ready) || slot >= 2 || !ready || ready == UINT64_MAX ||
                (request >> extra))
                throw std::runtime_error("Invalid shared shader request");
            const auto names = argv + 2 + slot * 3;
            {
                const auto producer = import_resource<ID3D12Fence>(device, names[1]);
                const auto consumer = import_resource<ID3D12Fence>(device, names[2]);
                if (producer->GetCompletedValue() != ready || consumer->GetCompletedValue() >= ready)
                    throw std::runtime_error("Invalid shared shader fence");
                const auto data = import_resource<ID3D12Resource>(device, names[0]);
                const auto desc = data->GetDesc();
                if (desc.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER || desc.Width != Payload ||
                    !(desc.Flags & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS))
                    throw std::runtime_error("Invalid shared shader buffer");

                if (queue.last_fence()) queue.reopen();
                auto* list = queue.commands();
                record_copy(list, data.Get(), before.Get());
                list->SetPipelineState(pipeline.pipeline.Get());
                transition(list, data.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                record_workload(list, data.Get(), pipeline.root.Get());
                transition(list, data.Get(), D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
                record_copy(list, data.Get(), after.Get());
                queue.finish();
                if (hardware.debug_layer) validate_debug_messages(device);
                check(consumer->Signal(ready), "Signal completed client shader work");
            }
            if (std::printf("dispatch %u %llu %llu %u\n", slot, ready, queue.last_fence(),
                            unsigned(hardware.debug_layer)) < 0)
                throw std::runtime_error("Report client dispatch");
            emit_payload(before.Get());
            emit_payload(after.Get());
            if (std::fflush(stdout) != 0) throw std::runtime_error("Flush client dispatch");
        }
        if (std::ferror(stdin)) throw std::runtime_error("Read client request");
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
