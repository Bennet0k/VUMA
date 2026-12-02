// SPDX-License-Identifier: MPL-2.0

#include "compute.hpp"
#include <fcntl.h>
#include <io.h>
#include <string_view>

static constexpr unsigned MaxRuns = 8;
static constexpr unsigned MaxPatches = 32;

struct Run {
    UINT start;
    UINT length;
};

template <class Char>
static UINT parse_number(std::basic_string_view<Char> text) {
    if (text.empty() || text.size() > 4) throw std::runtime_error("Invalid byte range");
    UINT value = 0;
    for (const auto digit : text) {
        if (digit < '0' || digit > '9') throw std::runtime_error("Invalid byte range");
        value = value * 10 + UINT(digit - '0');
    }
    return value;
}

struct PatchPlan {
    std::vector<Run> runs;
    UINT bytes = 0;

    template <class Char>
    void add(std::basic_string_view<Char> text) {
        const auto separator = text.find(':');
        if (separator == text.npos || runs.size() == MaxRuns) throw std::runtime_error("Invalid byte range");
        const auto start = parse_number(text.substr(0, separator));
        const auto length = parse_number(text.substr(separator + 1));
        if (!length || start + length > Payload ||
            (!runs.empty() && start < runs.back().start + runs.back().length))
            throw std::runtime_error("Overlapping or out-of-bounds byte range");
        runs.push_back({start, length});
        bytes += length;
    }
};

class BufferCopy {
public:
    BufferCopy(const Bytes& initial, bool session)
        : gpu_hardware(select_hardware()), failure_fence(session ? 3u : 2u) {
        auto* device = gpu_hardware.device.Get();
        upload = buffer(device, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                        D3D12_RESOURCE_FLAG_NONE);
        gpu = buffer(device, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON,
                     D3D12_RESOURCE_FLAG_NONE);
        readback = buffer(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                          D3D12_RESOURCE_FLAG_NONE);
        D3D12_COMMAND_QUEUE_DESC desc{};
        desc.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        check(device->CreateCommandQueue(&desc, IID_PPV_ARGS(&queue)), "Create copy queue");
        check(device->CreateCommandAllocator(desc.Type, IID_PPV_ARGS(&allocator)), "Create allocator");
        check(device->CreateCommandList(0, desc.Type, allocator.Get(), nullptr,
                                        IID_PPV_ARGS(&list)), "Create copy list");
        check(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "Create copy fence");
        if (!event.value) throw std::runtime_error("CreateEvent failed");

        stage(initial.data(), Payload);
        transition(list.Get(), gpu.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        list->CopyBufferRegion(gpu.Get(), 0, upload.Get(), 0, Payload);
        transition(list.Get(), gpu.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON);
        complete();
    }

    Bytes patch(const PatchPlan& plan, const unsigned char* input) {
        stage(input, plan.bytes);
        check(allocator->Reset(), "Reset completed allocator");
        check(list->Reset(allocator.Get(), nullptr), "Reset completed copy list");
        transition(list.Get(), gpu.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        UINT source = 0;
        for (const auto& run : plan.runs) {
            list->CopyBufferRegion(gpu.Get(), run.start, upload.Get(), source, run.length);
            source += run.length;
        }
        transition(list.Get(), gpu.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE);
        list->CopyBufferRegion(readback.Get(), 0, gpu.Get(), 0, Payload);
        transition(list.Get(), gpu.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
        complete();

        if (gpu_hardware.debug_layer) validate_debug_messages(gpu_hardware.device.Get());
        Bytes output{};
        void* bytes = nullptr;
        const D3D12_RANGE empty{0, 0}, readable{0, Payload};
        check(readback->Map(0, &readable, &bytes), "Map dirty readback");
        std::memcpy(output.data(), bytes, output.size());
        readback->Unmap(0, &empty);
        return output;
    }

    bool debug_layer() const { return gpu_hardware.debug_layer; }
    UINT64 last_fence() const { return completed; }

private:
    void stage(const unsigned char* input, UINT count) {
        void* bytes = nullptr;
        const D3D12_RANGE empty{0, 0}, written{0, count};
        check(upload->Map(0, &empty, &bytes), "Map dirty upload");
        std::memcpy(bytes, input, count);
        upload->Unmap(0, &written);
    }

    void complete() {
        const auto value = completed + 1;
        check(list->Close(), "Close copy list");
        check(fence->SetEventOnCompletion(value, event.value), "Register copy fence");
        ID3D12CommandList* submission[]{list.Get()};
        queue->ExecuteCommandLists(1, submission);
#ifdef VUMA_TEST_UNSIGNALED_FENCE
        if (value == failure_fence) {
            WaitForSingleObject(event.value, 25);
            abort_submission("Dirty-copy worker stopped without signaling its patch fence");
        }
#endif
        if (FAILED(queue->Signal(fence.Get(), value)) || WaitForSingleObject(event.value, 15000) != WAIT_OBJECT_0 ||
            fence->GetCompletedValue() != value || FAILED(gpu_hardware.device->GetDeviceRemovedReason()))
            abort_submission("Dirty-copy fence did not confirm completion");
        completed = value;
    }

    Hardware gpu_hardware;
    const unsigned failure_fence;
    ComPtr<ID3D12Resource> upload, gpu, readback;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> list;
    ComPtr<ID3D12Fence> fence;
    Handle event;
    UINT64 completed = 0;
};

static void write_output(const Bytes& bytes) {
    if (std::fwrite(bytes.data(), 1, bytes.size(), stdout) != bytes.size() || std::fflush(stdout) != 0)
        throw std::runtime_error("Cannot report dirty copy");
}

static void read_exact(unsigned char* bytes, size_t count) {
    if (std::fread(bytes, 1, count, stdin) != count || std::ferror(stdin))
        throw std::runtime_error("Invalid dirty-copy payload");
}

static void run_session(const Bytes& initial) {
    BufferCopy copy(initial, true);
    std::printf("VUMA-DIRTY-SESSION/1 %u 1\n", unsigned(copy.debug_layer()));
    if (std::fflush(stdout) != 0) throw std::runtime_error("Cannot report dirty session readiness");

    for (unsigned index = 0; index < MaxPatches; ++index) {
        char header[128]{};
        if (!std::fgets(header, sizeof(header), stdin)) {
            if (std::feof(stdin) && !std::ferror(stdin)) return;
            throw std::runtime_error("Cannot read dirty-copy header");
        }
        std::string_view text(header);
        if (text.empty() || text.back() != '\n') throw std::runtime_error("Invalid dirty-copy header");
        text.remove_suffix(1);
        PatchPlan plan;
        auto separator = text.find(' ');
        while (separator != text.npos) {
            plan.add(text.substr(0, separator));
            text.remove_prefix(separator + 1);
            separator = text.find(' ');
        }
        plan.add(text);
        Bytes input{};
        read_exact(input.data(), plan.bytes);
        const auto output = copy.patch(plan, input.data());
        std::printf("VUMA-DIRTY-STEP/1 %u %zu %llu\n", plan.bytes, plan.runs.size(), copy.last_fence());
        write_output(output);
    }
    if (std::fgetc(stdin) != EOF || std::ferror(stdin))
        throw std::runtime_error("Dirty session exceeded patch capacity");
}

int wmain(int argc, wchar_t** argv) {
    try {
        if (argc < 2 || argc > 9) throw std::runtime_error("Expected one to eight byte ranges or --session");
        if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0)
            throw std::runtime_error("Cannot configure worker pipes");
        Bytes initial{};
        read_exact(initial.data(), initial.size());
        if (argc == 2 && std::wstring_view(argv[1]) == L"--session") {
            run_session(initial);
            return 0;
        }
        PatchPlan plan;
        for (int i = 1; i < argc; ++i) plan.add(std::wstring_view(argv[i]));
        Bytes input{};
        read_exact(input.data(), plan.bytes);
        if (std::fgetc(stdin) != EOF || std::ferror(stdin)) throw std::runtime_error("Unexpected dirty-copy data");
        BufferCopy copy(initial, false);
        const auto output = copy.patch(plan, input.data());
        std::printf("VUMA-DIRTY-COPY/1\n%u %u %u %zu %llu\n", unsigned(copy.debug_layer()),
                    Payload, plan.bytes, plan.runs.size(), copy.last_fence());
        write_output(output);
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
