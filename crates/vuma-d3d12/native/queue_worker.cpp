// SPDX-License-Identifier: MPL-2.0

#include "compute.hpp"
#include <fcntl.h>
#include <io.h>
#include <string_view>

static constexpr unsigned Capacity = 2;

struct Commands {
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> list;
};

static Commands open(ID3D12Device* device, D3D12_COMMAND_LIST_TYPE type, ID3D12PipelineState* pipeline = nullptr) {
    Commands commands;
    check(device->CreateCommandAllocator(type, IID_PPV_ARGS(&commands.allocator)), "Create allocator");
    check(device->CreateCommandList(0, type, commands.allocator.Get(), pipeline, IID_PPV_ARGS(&commands.list)),
          "Create command list");
    return commands;
}

static ComPtr<ID3D12CommandQueue> queue(ID3D12Device* device, D3D12_COMMAND_LIST_TYPE type) {
    D3D12_COMMAND_QUEUE_DESC desc{};
    desc.Type = type;
    ComPtr<ID3D12CommandQueue> result;
    check(device->CreateCommandQueue(&desc, IID_PPV_ARGS(&result)), "Create queue");
    return result;
}

static void submit(ID3D12CommandQueue* queue, const Commands& commands, ID3D12Fence* fence, UINT64 value) {
    ID3D12CommandList* list[]{commands.list.Get()};
    queue->ExecuteCommandLists(1, list);
    if (FAILED(queue->Signal(fence, value))) abort_submission("Queue signal failed");
}

struct WorkItem {
    ComPtr<ID3D12Resource> staging;
    ComPtr<ID3D12Resource> gpu;
    ComPtr<ID3D12Resource> output;
    Commands upload;
    Commands compute;
    Commands readback;
};

static WorkItem prepare(ID3D12Device* device, const WorkloadPipeline& program, const Bytes& input) {
    WorkItem item{
        buffer(device, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_RESOURCE_FLAG_NONE),
        buffer(device, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
        buffer(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE),
        open(device, D3D12_COMMAND_LIST_TYPE_COPY),
        open(device, D3D12_COMMAND_LIST_TYPE_COMPUTE, program.pipeline.Get()),
        open(device, D3D12_COMMAND_LIST_TYPE_COPY)
    };
    void* mapped = nullptr;
    const D3D12_RANGE empty{0, 0};
    const D3D12_RANGE payload{0, Payload};
    check(item.staging->Map(0, &empty, &mapped), "Map upload");
    std::memcpy(mapped, input.data(), input.size());
    item.staging->Unmap(0, &payload);

    // Buffer copy promotion and decay allow the copy queue handoff in COMMON.
    item.upload.list->CopyBufferRegion(item.gpu.Get(), 0, item.staging.Get(), 0, Payload);
    check(item.upload.list->Close(), "Close upload");

    auto* list = item.compute.list.Get();
    transition(list, item.gpu.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    record_workload(list, item.gpu.Get(), program.root.Get());
    transition(list, item.gpu.Get(), D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
    check(list->Close(), "Close compute");

    item.readback.list->CopyBufferRegion(item.output.Get(), 0, item.gpu.Get(), 0, Payload);
    check(item.readback.list->Close(), "Close readback");
    return item;
}

static void run(const std::filesystem::path& shader, unsigned count, const std::array<Bytes, Capacity>& input) {
    const auto hardware = select_hardware();
    const auto& device = hardware.device;
    const auto program = workload_pipeline(device.Get(), shader);
    const auto copy = queue(device.Get(), D3D12_COMMAND_LIST_TYPE_COPY);
    const auto compute = queue(device.Get(), D3D12_COMMAND_LIST_TYPE_COMPUTE);
    ComPtr<ID3D12Fence> copied;
    ComPtr<ID3D12Fence> computed;
    check(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&copied)), "Create copy fence");
    check(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&computed)), "Create compute fence");
    std::array<WorkItem, Capacity> work;
    for (unsigned i = 0; i < count; ++i) work[i] = prepare(device.Get(), program, input[i]);

    Handle event;
    if (!event.value) throw std::runtime_error("CreateEvent failed");
    check(copied->SetEventOnCompletion(2 * count, event.value), "Register final fence");
    for (unsigned i = 0; i < count; ++i) {
        submit(copy.Get(), work[i].upload, copied.Get(), i + 1);
        if (FAILED(compute->Wait(copied.Get(), i + 1))) abort_submission("Compute wait failed");
        submit(compute.Get(), work[i].compute, computed.Get(), i + 1);
    }
    for (unsigned i = 0; i < count; ++i) {
        if (FAILED(copy->Wait(computed.Get(), i + 1))) abort_submission("Readback wait failed");
        submit(copy.Get(), work[i].readback, copied.Get(), count + i + 1);
    }
    if (WaitForSingleObject(event.value, 30000) != WAIT_OBJECT_0 ||
        copied->GetCompletedValue() != 2 * count || computed->GetCompletedValue() != count ||
        FAILED(device->GetDeviceRemovedReason()))
        abort_submission("Queue dependencies did not complete");

    if (hardware.debug_layer) validate_debug_messages(device.Get());
    std::printf("VUMA-QUEUES/1\n%u %u %u %u\n", count, count * 2, count, unsigned(hardware.debug_layer));
    const D3D12_RANGE empty{0, 0};
    const D3D12_RANGE payload{0, Payload};
    for (unsigned i = 0; i < count; ++i) {
        void* mapped = nullptr;
        check(work[i].output->Map(0, &payload, &mapped), "Map readback");
        const auto written = std::fwrite(mapped, 1, Payload, stdout);
        work[i].output->Unmap(0, &empty);
        if (written != Payload) throw std::runtime_error("Cannot write queue result");
    }
    if (std::fflush(stdout) != 0) throw std::runtime_error("Cannot flush queue result");
}

int wmain(int argc, wchar_t** argv) {
    try {
        if (argc != 3) throw std::runtime_error("Expected shader and job count");
        const std::wstring_view arg = argv[2];
        if (arg.size() != 1 || arg[0] < L'1' || arg[0] > L'0' + Capacity)
            throw std::runtime_error("Batch exceeds worker capacity");
        const auto count = static_cast<unsigned>(arg[0] - L'0');
        std::array<Bytes, Capacity> input{};
        if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0 ||
            std::fread(input.data(), sizeof(Bytes), count, stdin) != count ||
            std::fgetc(stdin) != EOF || std::ferror(stdin))
            throw std::runtime_error("Cannot read batch");
        run(argv[1], count, input);
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
