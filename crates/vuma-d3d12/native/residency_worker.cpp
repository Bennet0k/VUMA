// SPDX-License-Identifier: MPL-2.0

#include "compute.hpp"
#include <fcntl.h>
#include <io.h>
#include <string_view>

struct Budget {
    DXGI_QUERY_VIDEO_MEMORY_INFO local{};
    DXGI_QUERY_VIDEO_MEMORY_INFO non_local{};
};

static Budget query(IDXGIAdapter3* adapter) {
    Budget info{};
    check(adapter->QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &info.local), "Query local budget");
    check(adapter->QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &info.non_local), "Query non-local budget");
    return info;
}

static void print_budget(const Budget& info) {
    if (std::printf("%llu %llu %llu %llu\n", info.local.Budget, info.local.CurrentUsage,
                    info.non_local.Budget, info.non_local.CurrentUsage) < 0)
        throw std::runtime_error("Cannot report DXGI budget");
}

class Transfer {
public:
    explicit Transfer(ID3D12Device* device)
        : device(device),
          upload(buffer(device, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                        D3D12_RESOURCE_FLAG_NONE)),
          readback(buffer(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                          D3D12_RESOURCE_FLAG_NONE)) {
        D3D12_COMMAND_QUEUE_DESC desc{};
        desc.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        check(device->CreateCommandQueue(&desc, IID_PPV_ARGS(&queue)), "Create queue");
        check(device->CreateCommandAllocator(desc.Type, IID_PPV_ARGS(&allocator)), "Create allocator");
        check(device->CreateCommandList(0, desc.Type, allocator.Get(), nullptr,
                                        IID_PPV_ARGS(&list)), "Create list");
        check(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "Create fence");
        if (!event.value) throw std::runtime_error("CreateEvent failed");
    }

    Bytes copy(ID3D12Resource* local, const Bytes& input, bool write = true) {
        const D3D12_RANGE empty{0, 0};
        const D3D12_RANGE payload{0, Payload};
        if (completed) {
            check(allocator->Reset(), "Reset completed allocator");
            check(list->Reset(allocator.Get(), nullptr), "Reset completed list");
        }
        if (write) {
            void* mapped = nullptr;
            check(upload->Map(0, &empty, &mapped), "Map upload");
            std::memcpy(mapped, input.data(), input.size());
            upload->Unmap(0, &payload);
        }
        if (local) {
            if (write) {
                transition(list.Get(), local, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
                list->CopyBufferRegion(local, 0, upload.Get(), 0, Payload);
                transition(list.Get(), local, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE);
            } else {
                transition(list.Get(), local, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
            }
            list->CopyBufferRegion(readback.Get(), 0, local, 0, Payload);
            transition(list.Get(), local, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
        } else {
            list->CopyBufferRegion(readback.Get(), 0, upload.Get(), 0, Payload);
        }

        const auto target = completed + 1;
        check(list->Close(), "Close list");
        check(fence->SetEventOnCompletion(target, event.value), "Register fence event");
        ID3D12CommandList* submission[]{list.Get()};
        queue->ExecuteCommandLists(1, submission);
        if (FAILED(queue->Signal(fence.Get(), target)) ||
            WaitForSingleObject(event.value, 15000) != WAIT_OBJECT_0)
            abort_submission("Residency fence did not signal");
        if (fence->GetCompletedValue() != target || FAILED(device->GetDeviceRemovedReason()))
            abort_submission("Residency fence did not confirm completion");
        completed = target;
        void* output = nullptr;
        check(readback->Map(0, &payload, &output), "Map readback");
        Bytes result{};
        std::memcpy(result.data(), output, result.size());
        readback->Unmap(0, &empty);
        if (result != input) throw std::runtime_error("Residency copy did not preserve data");
        return result;
    }

    UINT64 last_fence() const { return completed; }

private:
    ID3D12Device* device;
    ComPtr<ID3D12Resource> upload;
    ComPtr<ID3D12Resource> readback;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> list;
    ComPtr<ID3D12Fence> fence;
    Handle event;
    UINT64 completed = 0;
};

static constexpr UINT64 AllocationBytes = 65536;
static constexpr UINT64 Headroom = 16 * 1024 * 1024;

static bool can_place(const Budget& budget, UINT64 cap) {
    return cap >= AllocationBytes && budget.local.Budget >= budget.local.CurrentUsage &&
           budget.local.Budget - budget.local.CurrentUsage >= Headroom + AllocationBytes;
}
static void run(const Hardware& hardware, IDXGIAdapter3* adapter, bool resident, const Bytes& input) {
    const auto& device = hardware.device;
    const auto before = query(adapter);
    if (resident && !can_place(before, AllocationBytes))
        throw std::runtime_error("Local budget declined before allocation");

    Transfer transfer(device.Get());
    Bytes output{};
    Budget active{}, evicted{}, restored{};
    if (resident) {
        const auto local = buffer(device.Get(), D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON,
                                  D3D12_RESOURCE_FLAG_NONE);
        transfer.copy(local.Get(), input);
        active = query(adapter);
        ID3D12Pageable* objects[]{local.Get()};
        check(device->Evict(1, objects), "Evict completed local buffer");
        evicted = query(adapter);
        check(device->MakeResident(1, objects), "MakeResident for local buffer");
        restored = query(adapter);
        output = transfer.copy(local.Get(), input, false);
    } else {
        output = transfer.copy(nullptr, input);
        active = query(adapter);
    }
    if (hardware.debug_layer) validate_debug_messages(device.Get());
    std::printf("VUMA-RESIDENCY/1\n%s %u\n", resident ? "resident 1 1 2" : "staged 0 0 1",
                unsigned(hardware.debug_layer));
    print_budget(before);
    print_budget(active);
    if (resident) {
        print_budget(evicted);
        print_budget(restored);
    }
    if (std::fwrite(output.data(), 1, output.size(), stdout) != output.size() || std::fflush(stdout) != 0)
        throw std::runtime_error("Cannot write residency result");
}


static void run_session(const Hardware& hardware, IDXGIAdapter3* adapter) {
    const auto& device = hardware.device;
    Transfer transfer(device.Get());
    ComPtr<ID3D12Resource> local;
    bool active = false;
    Bytes last_local{};
    std::printf("VUMA-RESIDENCY-SESSION/2\n%u\n", unsigned(hardware.debug_layer));
    for (unsigned step = 0; step < 5; ++step) {
        print_budget(query(adapter));
        if (std::fflush(stdout) != 0) throw std::runtime_error("Cannot report DXGI budget");
        const int command = std::fgetc(stdin);
        Bytes input{};
        if ((command != 'R' && command != 'S') ||
            std::fread(input.data(), 1, input.size(), stdin) != input.size() || std::ferror(stdin))
            throw std::runtime_error("Expected a complete residency request");
        const bool resident = command == 'R';
        if (resident && !can_place(query(adapter), AllocationBytes))
            throw std::runtime_error("Local budget declined before the residency request");
        const char* action = "none";
        std::array<Bytes, 2> output{};
        size_t count = 0;
        if (resident && !local) {
            local = buffer(device.Get(), D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON,
                           D3D12_RESOURCE_FLAG_NONE);
            active = true;
            action = "create";
        } else if (active && !resident) {
            ID3D12Pageable* objects[]{local.Get()};
            check(device->Evict(1, objects), "Evict completed session buffer");
            active = false;
            action = "evict";
        } else if (resident && !active) {
            ID3D12Pageable* objects[]{local.Get()};
            check(device->MakeResident(1, objects), "Restore completed session buffer");
            active = true;
            action = "restore";
            output[count++] = transfer.copy(local.Get(), last_local, false);
        }
        output[count++] = transfer.copy(resident ? local.Get() : nullptr, input);
        if (resident) last_local = input;
        if (hardware.debug_layer) validate_debug_messages(device.Get());
        if (std::printf("%s %s %llu\n", resident ? "resident" : "staged", action, transfer.last_fence()) < 0 ||
            std::fwrite(output.data(), sizeof(Bytes), count, stdout) != count || std::fflush(stdout) != 0)
            throw std::runtime_error("Cannot report residency stage");
    }
    if (std::fgetc(stdin) != EOF || std::ferror(stdin)) throw std::runtime_error("Unexpected residency request");
}
int wmain(int argc, wchar_t** argv) {
    try {
        if (argc != 2) throw std::runtime_error("Expected --query, --resident, --staged or --session");
        const std::wstring_view mode = argv[1];
        const auto hardware = select_hardware();
        ComPtr<IDXGIAdapter3> adapter;
        check(hardware.dxgi.As(&adapter), "Query IDXGIAdapter3");
        if (_setmode(_fileno(stdout), _O_BINARY) < 0) throw std::runtime_error("Cannot configure stdout");
        if (mode == L"--query") {
            std::printf("VUMA-BUDGET/1\n");
            print_budget(query(adapter.Get()));
        } else if (mode == L"--session") {
            if (_setmode(_fileno(stdin), _O_BINARY) < 0) throw std::runtime_error("Cannot configure stdin");
            run_session(hardware, adapter.Get());
        } else {
            if (mode != L"--staged" && mode != L"--resident") throw std::runtime_error("Invalid residency mode");
            Bytes input{};
            if (_setmode(_fileno(stdin), _O_BINARY) < 0 ||
                std::fread(input.data(), 1, input.size(), stdin) != input.size() ||
                std::fgetc(stdin) != EOF || std::ferror(stdin))
                throw std::runtime_error("Expected a complete residency payload");
            run(hardware, adapter.Get(), mode == L"--resident", input);
        }
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
