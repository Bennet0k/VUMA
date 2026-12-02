// SPDX-License-Identifier: MPL-2.0

#include "compute.hpp"
#include <fcntl.h>
#include <io.h>
#include <string_view>

static constexpr unsigned Capacity = 2;

struct Clock {
    UINT64 gpu{};
    UINT64 cpu{};
    UINT64 frequency{};
};

struct TimestampPair {
    UINT64 begin;
    UINT64 end;
};

struct Trace {
    ComPtr<ID3D12QueryHeap> heap;
    ComPtr<ID3D12Resource> readback;
    Clock clock;

    void start(ID3D12GraphicsCommandList* list, UINT pair) const {
        if (heap) list->EndQuery(heap.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 2 * pair);
    }

    void stop(ID3D12GraphicsCommandList* list, UINT pair) const {
        if (!heap) return;
        list->EndQuery(heap.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 2 * pair + 1);
        list->ResolveQueryData(heap.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 2 * pair, 2,
                               readback.Get(), pair * sizeof(TimestampPair));
    }

    TimestampPair inspect(UINT pair) const {
        const SIZE_T start = pair * sizeof(TimestampPair);
        const D3D12_RANGE span{start, start + sizeof(TimestampPair)};
        void* mapped = nullptr;
        check(readback->Map(0, &span, &mapped), "Map queue timestamps");
        TimestampPair result{};
        std::memcpy(&result, static_cast<const unsigned char*>(mapped) + start, sizeof(result));
        const D3D12_RANGE empty{0, 0};
        readback->Unmap(0, &empty);
        if (result.end < result.begin) throw std::runtime_error("Invalid timestamp order");
        return result;
    }
};

static Trace trace(ID3D12Device* device, ID3D12CommandQueue* queue, D3D12_QUERY_HEAP_TYPE type, UINT pairs) {
    Trace result{};
    check(queue->GetTimestampFrequency(&result.clock.frequency), "GetTimestampFrequency");
    check(queue->GetClockCalibration(&result.clock.gpu, &result.clock.cpu), "GetClockCalibration");
    if (!result.clock.frequency) throw std::runtime_error("Queue timestamp frequency is zero");
    const D3D12_QUERY_HEAP_DESC desc{type, 2 * pairs, 0};
    check(device->CreateQueryHeap(&desc, IID_PPV_ARGS(&result.heap)), "Create timestamp heap");
    result.readback = buffer(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                             D3D12_RESOURCE_FLAG_NONE, pairs * sizeof(TimestampPair));
    return result;
}

static double difference(UINT64 tick, UINT64 origin) {
    return tick >= origin ? double(tick - origin) : -double(origin - tick);
}

static void report(const Trace& trace, UINT pair, UINT64 origin, double cpu_frequency) {
    const auto ticks = trace.inspect(pair);
    const double base = difference(trace.clock.cpu, origin) * 1.0e9 / cpu_frequency;
    const double nanos = 1.0e9 / double(trace.clock.frequency);
    std::printf(" %.0f %.0f", base + difference(ticks.begin, trace.clock.gpu) * nanos,
                base + difference(ticks.end, trace.clock.gpu) * nanos);
}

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

static WorkItem prepare(ID3D12Device* device, const WorkloadPipeline& program, const Bytes& input,
                        const Trace& copy, const Trace& compute, UINT job, UINT count) {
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
    copy.start(item.upload.list.Get(), job);
    item.upload.list->CopyBufferRegion(item.gpu.Get(), 0, item.staging.Get(), 0, Payload);
    copy.stop(item.upload.list.Get(), job);
    check(item.upload.list->Close(), "Close upload");

    auto* list = item.compute.list.Get();
    compute.start(list, job);
    transition(list, item.gpu.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    record_workload(list, item.gpu.Get(), program.root.Get());
    transition(list, item.gpu.Get(), D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
    compute.stop(list, job);
    check(list->Close(), "Close compute");

    copy.start(item.readback.list.Get(), count + job);
    item.readback.list->CopyBufferRegion(item.output.Get(), 0, item.gpu.Get(), 0, Payload);
    copy.stop(item.readback.list.Get(), count + job);
    check(item.readback.list->Close(), "Close readback");
    return item;
}

struct Submission {
    unsigned job{};
    unsigned stage{};
    unsigned signal{};
    unsigned wait{};
};

static std::array<Submission, Capacity * 3> parse_schedule(std::wstring_view wire, unsigned count) {
    if (wire.size() != count * 9) throw std::runtime_error("Invalid queue schedule length");
    const auto digit = [](wchar_t value) -> unsigned {
        if (value < L'0' || value > L'9') throw std::runtime_error("Invalid schedule digit");
        return static_cast<unsigned>(value - L'0');
    };
    std::array<Submission, Capacity * 3> actions{};
    std::array<unsigned, Capacity * 3> seen{};
    unsigned signals[2]{};
    for (unsigned index = 0; index < count * 3; ++index) {
        const auto id = digit(wire[3 * index]);
        const auto signal = digit(wire[3 * index + 1]);
        const auto wait = digit(wire[3 * index + 2]);
        if (id >= count * 3 || seen[id]) throw std::runtime_error("Invalid or repeated queue action");
        const auto stage = id % 3;
        const auto engine = stage == 1 ? 1 : 0;
        const auto dependency = stage == 0 ? 0 : seen[id - 1];
        if (signal != ++signals[engine] || wait != dependency || (stage != 0 && !dependency))
            throw std::runtime_error("Unconfirmed dependency or invalid queue fence");
        seen[id] = signal;
        actions[index] = {id / 3, stage, signal, wait};
    }
    return actions;
}

static void run(const std::filesystem::path& shader, unsigned count, const std::array<Bytes, Capacity>& input,
                const std::array<Submission, Capacity * 3>& schedule) {
    const auto hardware = select_hardware();
    const auto& device = hardware.device;
    const auto program = workload_pipeline(device.Get(), shader);
    const auto copy = queue(device.Get(), D3D12_COMMAND_LIST_TYPE_COPY);
    const auto compute = queue(device.Get(), D3D12_COMMAND_LIST_TYPE_COMPUTE);
    ComPtr<ID3D12Fence> copied;
    ComPtr<ID3D12Fence> computed;
    check(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&copied)), "Create copy fence");
    check(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&computed)), "Create compute fence");
    D3D12_FEATURE_DATA_D3D12_OPTIONS3 caps{};
    const bool timestamps = SUCCEEDED(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS3, &caps, sizeof(caps))) &&
                            caps.CopyQueueTimestampQueriesSupported;
    Trace copy_trace, compute_trace;
    LARGE_INTEGER cpu_frequency{};
    if (timestamps) {
        if (!QueryPerformanceFrequency(&cpu_frequency) || cpu_frequency.QuadPart <= 0)
            throw std::runtime_error("QPC frequency unavailable");
        copy_trace = trace(device.Get(), copy.Get(), D3D12_QUERY_HEAP_TYPE_COPY_QUEUE_TIMESTAMP, count * 2);
        compute_trace = trace(device.Get(), compute.Get(), D3D12_QUERY_HEAP_TYPE_TIMESTAMP, count);
    }
    std::array<WorkItem, Capacity> work;
    for (unsigned i = 0; i < count; ++i)
        work[i] = prepare(device.Get(), program, input[i], copy_trace, compute_trace, i, count);

    Handle event;
    if (!event.value) throw std::runtime_error("CreateEvent failed");
    check(copied->SetEventOnCompletion(2 * count, event.value), "Register final fence");
    for (unsigned i = 0; i < count * 3; ++i) {
        const auto& action = schedule[i];
        const auto& job = work[action.job];
        const bool compute_stage = action.stage == 1;
        auto* current = compute_stage ? compute.Get() : copy.Get();
        auto* fence = compute_stage ? computed.Get() : copied.Get();
        auto* other = compute_stage ? copied.Get() : computed.Get();
        const auto& commands = compute_stage ? job.compute : action.stage == 0 ? job.upload : job.readback;
        if (action.wait && FAILED(current->Wait(other, action.wait))) abort_submission("Cross-queue wait failed");
        submit(current, commands, fence, action.signal);
    }
    if (WaitForSingleObject(event.value, 30000) != WAIT_OBJECT_0 ||
        copied->GetCompletedValue() != 2 * count || computed->GetCompletedValue() != count ||
        FAILED(device->GetDeviceRemovedReason()))
        abort_submission("Queue dependencies did not complete");

    if (hardware.debug_layer) validate_debug_messages(device.Get());
    std::printf("VUMA-QUEUES/2\n%u %u %u %u\n", count, count * 2, count, unsigned(hardware.debug_layer));
    if (timestamps) {
        std::printf("timed");
        const auto origin = copy_trace.clock.cpu;
        for (unsigned i = 0; i < count; ++i) {
            report(copy_trace, i, origin, double(cpu_frequency.QuadPart));
            report(compute_trace, i, origin, double(cpu_frequency.QuadPart));
            report(copy_trace, count + i, origin, double(cpu_frequency.QuadPart));
        }
        std::putchar('\n');
    } else {
        std::printf("unavailable\n");
    }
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
        if (argc != 4) throw std::runtime_error("Expected shader, job count and schedule");
        const std::wstring_view arg = argv[2];
        if (arg.size() != 1 || arg[0] < L'1' || arg[0] > L'0' + Capacity)
            throw std::runtime_error("Batch exceeds worker capacity");
        const auto count = static_cast<unsigned>(arg[0] - L'0');
        const auto schedule = parse_schedule(argv[3], count);
        std::array<Bytes, Capacity> input{};
        if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0 ||
            std::fread(input.data(), sizeof(Bytes), count, stdin) != count ||
            std::fgetc(stdin) != EOF || std::ferror(stdin))
            throw std::runtime_error("Cannot read batch");
        run(argv[1], count, input, schedule);
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
