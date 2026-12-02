// SPDX-License-Identifier: MPL-2.0

#include "compute.hpp"
#include <fcntl.h>
#include <io.h>
#include <string_view>
#include <vector>

static constexpr unsigned Capacity = 2;
static constexpr unsigned MaxRounds = 32;
static constexpr unsigned MaxBlocks = 2048;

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

    void calibrate(ID3D12CommandQueue* queue) {
        check(queue->GetClockCalibration(&clock.gpu, &clock.cpu), "GetClockCalibration");
    }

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
    result.calibrate(queue);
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

static void print_trace(const Trace& copy, const Trace& compute, UINT count, double cpu_frequency) {
    if (!copy.heap) {
        std::printf("unavailable\n");
        return;
    }
    std::printf("timed");
    const auto origin = copy.clock.cpu;
    for (UINT i = 0; i < count; ++i) {
        report(copy, i, origin, cpu_frequency);
        report(compute, i, origin, cpu_frequency);
        report(copy, count + i, origin, cpu_frequency);
    }
    std::putchar('\n');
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

static WorkItem allocate(ID3D12Device* device, const WorkloadPipeline& program, UINT bytes) {
    return {
        buffer(device, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_RESOURCE_FLAG_NONE, bytes),
        buffer(device, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, bytes),
        buffer(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE, bytes),
        open(device, D3D12_COMMAND_LIST_TYPE_COPY),
        open(device, D3D12_COMMAND_LIST_TYPE_COMPUTE, program.pipeline.Get()),
        open(device, D3D12_COMMAND_LIST_TYPE_COPY)
    };
}

static void reset(Commands& commands, ID3D12PipelineState* pipeline = nullptr) {
    check(commands.allocator->Reset(), "Reset completed allocator");
    check(commands.list->Reset(commands.allocator.Get(), pipeline), "Reset completed command list");
}

static void record(WorkItem& item, const WorkloadPipeline& program, const unsigned char* input, UINT blocks,
                   const Trace& copy, const Trace& compute, UINT job, UINT count, bool reuse) {
    const auto bytes = Payload * blocks;
    if (reuse) {
        reset(item.upload);
        reset(item.compute, program.pipeline.Get());
        reset(item.readback);
    }
    void* mapped = nullptr;
    const D3D12_RANGE empty{0, 0};
    const D3D12_RANGE payload{0, bytes};
    check(item.staging->Map(0, &empty, &mapped), "Map upload");
    std::memcpy(mapped, input, bytes);
    item.staging->Unmap(0, &payload);

    // Buffer copy promotion and decay allow the copy queue handoff in COMMON.
    copy.start(item.upload.list.Get(), job);
    item.upload.list->CopyBufferRegion(item.gpu.Get(), 0, item.staging.Get(), 0, bytes);
    copy.stop(item.upload.list.Get(), job);
    check(item.upload.list->Close(), "Close upload");

    auto* list = item.compute.list.Get();
    compute.start(list, job);
    transition(list, item.gpu.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    record_workload(list, item.gpu.Get(), program.root.Get(), blocks);
    transition(list, item.gpu.Get(), D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
    compute.stop(list, job);
    check(list->Close(), "Close compute");

    copy.start(item.readback.list.Get(), count + job);
    item.readback.list->CopyBufferRegion(item.output.Get(), 0, item.gpu.Get(), 0, bytes);
    copy.stop(item.readback.list.Get(), count + job);
    check(item.readback.list->Close(), "Close readback");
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

struct Options {
    unsigned rounds = 1;
    UINT blocks = 1;
    bool interactive = false;
    bool capture_timing = false;
    bool common_start = false;
};

static void run(const std::filesystem::path& shader, unsigned count, const Options& options,
                std::vector<unsigned char>& input, const std::array<Submission, Capacity * 3>& schedule) {
    const auto [rounds, blocks, interactive, capture_timing, common_start] = options;
    const auto hardware = select_hardware();
    const auto& device = hardware.device;
    const auto program = workload_pipeline(device.Get(), shader);
    const auto copy = queue(device.Get(), D3D12_COMMAND_LIST_TYPE_COPY);
    const auto compute = queue(device.Get(), D3D12_COMMAND_LIST_TYPE_COMPUTE);
    ComPtr<ID3D12Fence> copied;
    ComPtr<ID3D12Fence> computed;
    ComPtr<ID3D12Fence> start;
    if (common_start)
        check(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&start)), "Create common start fence");
    check(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&copied)), "Create copy fence");
    check(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&computed)), "Create compute fence");
    D3D12_FEATURE_DATA_D3D12_OPTIONS3 caps{};
    const bool timestamps = (capture_timing || (!interactive && rounds == 1)) && SUCCEEDED(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS3, &caps, sizeof(caps))) &&
                            caps.CopyQueueTimestampQueriesSupported;
    Trace copy_trace, compute_trace;
    LARGE_INTEGER cpu_frequency{};
    if (timestamps) {
        if (!QueryPerformanceFrequency(&cpu_frequency) || cpu_frequency.QuadPart <= 0)
            throw std::runtime_error("QPC frequency unavailable");
        copy_trace = trace(device.Get(), copy.Get(), D3D12_QUERY_HEAP_TYPE_COPY_QUEUE_TIMESTAMP, count * 2);
        compute_trace = trace(device.Get(), compute.Get(), D3D12_QUERY_HEAP_TYPE_TIMESTAMP, count);
    }
    const auto bytes = Payload * blocks;
    std::array<WorkItem, Capacity> work;
    for (unsigned i = 0; i < count; ++i) work[i] = allocate(device.Get(), program, bytes);

    Handle event;
    if (!event.value) throw std::runtime_error("CreateEvent failed");
    std::vector<unsigned char> output(input.size());
    const D3D12_RANGE empty{0, 0};
    const D3D12_RANGE payload{0, bytes};
    UINT64 copy_completed = 0;
    UINT64 compute_completed = 0;
    if (interactive) {
        std::printf("VUMA-QUEUE-OPEN/1 %u\n", unsigned(hardware.debug_layer));
        if (std::fflush(stdout) != 0) throw std::runtime_error("Cannot report worker readiness");
    }
    for (unsigned round = 0; round < rounds; ++round) {
        const auto offset = interactive ? 0u : round * count * bytes;
        if (interactive) {
            const auto received = std::fread(input.data(), 1, input.size(), stdin);
            if (received == 0 && std::feof(stdin) && !std::ferror(stdin)) return;
            if (received != input.size() || std::ferror(stdin))
                throw std::runtime_error("Incomplete interactive batch");
            if (timestamps) {
                copy_trace.calibrate(copy.Get());
                compute_trace.calibrate(compute.Get());
            }
        }
        for (unsigned i = 0; i < count; ++i)
            record(work[i], program, input.data() + offset + i * bytes, blocks, copy_trace, compute_trace, i, count, round != 0);

        const auto copy_target = copy_completed + 2 * count;
        const auto compute_target = compute_completed + count;
        check(copied->SetEventOnCompletion(copy_target, event.value), "Register final fence");
        if (start && (FAILED(copy->Wait(start.Get(), 1)) || FAILED(compute->Wait(start.Get(), 1))))
            abort_submission("Common start wait failed");
        for (unsigned i = 0; i < count * 3; ++i) {
            const auto& action = schedule[i];
            const auto& job = work[action.job];
            const bool compute_stage = action.stage == 1;
            auto* current = compute_stage ? compute.Get() : copy.Get();
            auto* fence = compute_stage ? computed.Get() : copied.Get();
            auto* other = compute_stage ? copied.Get() : computed.Get();
            const auto signal_base = compute_stage ? compute_completed : copy_completed;
            const auto wait_base = compute_stage ? copy_completed : compute_completed;
            const auto& commands = compute_stage ? job.compute : action.stage == 0 ? job.upload : job.readback;
            if (action.wait && FAILED(current->Wait(other, wait_base + action.wait)))
                abort_submission("Cross-queue wait failed");
            submit(current, commands, fence, signal_base + action.signal);
        }
        if (start && FAILED(start->Signal(1))) abort_submission("Common start signal failed");
        if (WaitForSingleObject(event.value, 15000) != WAIT_OBJECT_0 ||
            copied->GetCompletedValue() != copy_target || computed->GetCompletedValue() != compute_target ||
            FAILED(device->GetDeviceRemovedReason()))
            abort_submission("Queue dependencies did not complete");
        copy_completed = copy_target;
        compute_completed = compute_target;
        for (unsigned i = 0; i < count; ++i) {
            void* mapped = nullptr;
            check(work[i].output->Map(0, &payload, &mapped), "Map readback");
            std::memcpy(output.data() + offset + i * bytes, mapped, bytes);
            work[i].output->Unmap(0, &empty);
        }
        if (interactive) {
            if (hardware.debug_layer) validate_debug_messages(device.Get());
#ifdef VUMA_TEST_UNSIGNALED_FENCE
            if (round == 1) abort_submission("Test worker exits before publishing its second receipt");
#endif
            if (std::printf("VUMA-QUEUE-REPLY/1 %u %llu %llu\n", round + 1, copy_completed, compute_completed) < 0)
                throw std::runtime_error("Cannot report interactive completion");
            if (capture_timing) print_trace(copy_trace, compute_trace, count, double(cpu_frequency.QuadPart));
            if (std::fwrite(output.data(), 1, output.size(), stdout) != output.size() || std::fflush(stdout) != 0)
                throw std::runtime_error("Cannot publish interactive completion");
        }
    }
    if (interactive) {
        if (std::fgetc(stdin) != EOF || std::ferror(stdin))
            throw std::runtime_error("Interactive session exceeded batch limit");
        return;
    }

    if (hardware.debug_layer) validate_debug_messages(device.Get());
    if (rounds > 1) {
        std::printf("VUMA-SESSION/1\n%u %u %llu %llu %u\n", rounds, count, copy_completed, compute_completed,
                    unsigned(hardware.debug_layer));
    } else {
        std::printf("VUMA-QUEUES/2\n%u %llu %llu %u\n", count, copy_completed, compute_completed,
                    unsigned(hardware.debug_layer));
        print_trace(copy_trace, compute_trace, count, double(cpu_frequency.QuadPart));
    }
    if (std::fwrite(output.data(), 1, output.size(), stdout) != output.size() ||
        std::fflush(stdout) != 0) throw std::runtime_error("Cannot write queue result");
}

int wmain(int argc, wchar_t** argv) {
    try {
        if (argc != 4 && argc != 5) throw std::runtime_error("Expected shader, job count, schedule and optional rounds");
        const std::wstring_view arg = argv[2];
        if (arg.size() != 1 || arg[0] < L'1' || arg[0] > L'0' + Capacity)
            throw std::runtime_error("Batch exceeds worker capacity");
        const auto count = static_cast<unsigned>(arg[0] - L'0');
        const auto schedule = parse_schedule(argv[3], count);
        Options options;
        auto& [rounds, blocks, interactive, capture_timing, common_start] = options;
        capture_timing = argc == 5 && std::wstring_view(argv[4]) == L"--interactive-timed";
        interactive = capture_timing || (argc == 5 && std::wstring_view(argv[4]) == L"--interactive");
        if (interactive) {
            if (count != Capacity) throw std::runtime_error("Interactive sessions require two jobs per batch");
            rounds = MaxRounds;
        } else if (argc == 5) {
            std::wstring_view text = argv[4];
            common_start = text.substr(0, 13) == L"--wide-start=";
            if (common_start) text.remove_prefix(13);
            const bool wide = common_start || text.substr(0, 7) == L"--wide=";
            if (wide && !common_start) text.remove_prefix(7);
            if (text.empty() || text.size() > 4) throw std::runtime_error("Invalid work size");
            unsigned size = 0;
            for (const auto digit : text) {
                if (digit < L'0' || digit > L'9') throw std::runtime_error("Invalid work size");
                size = size * 10 + static_cast<unsigned>(digit - L'0');
            }
            if (size < 2 || size > (wide ? MaxBlocks : MaxRounds))
                throw std::runtime_error("Work size exceeds capacity");
            if (wide) blocks = size;
            else rounds = size;
        }
        std::vector<unsigned char> input(size_t{count} * (interactive ? 1 : rounds) * blocks * Payload);
        if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0)
            throw std::runtime_error("Cannot configure worker pipes");
        if (!interactive && (std::fread(input.data(), 1, input.size(), stdin) != input.size() ||
            std::fgetc(stdin) != EOF || std::ferror(stdin)))
            throw std::runtime_error("Cannot read batch");
        run(argv[1], count, options, input, schedule);
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
