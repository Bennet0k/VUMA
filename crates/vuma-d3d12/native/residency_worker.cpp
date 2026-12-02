// SPDX-License-Identifier: MPL-2.0

#include "budget.hpp"
#include "direct_batch.hpp"
#include <fcntl.h>
#include <io.h>
#include <string_view>

class Transfer {
public:
    explicit Transfer(ID3D12Device* device)
        : batch(device),
          upload(buffer(device, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                        D3D12_RESOURCE_FLAG_NONE)),
          readback(buffer(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                          D3D12_RESOURCE_FLAG_NONE)) {
    }

    Bytes copy(ID3D12Resource* local, const Bytes& input, bool write = true) {
        const D3D12_RANGE empty{0, 0};
        const D3D12_RANGE payload{0, Payload};
        if (batch.last_fence()) batch.reopen();
        auto* list = batch.commands();
        if (write) {
            void* mapped = nullptr;
            check(upload->Map(0, &empty, &mapped), "Map upload");
            std::memcpy(mapped, input.data(), input.size());
            upload->Unmap(0, &payload);
        }
        if (local) {
            if (write) {
                transition(list, local, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
                list->CopyBufferRegion(local, 0, upload.Get(), 0, Payload);
                transition(list, local, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE);
            } else {
                transition(list, local, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
            }
            list->CopyBufferRegion(readback.Get(), 0, local, 0, Payload);
            transition(list, local, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
        } else {
            list->CopyBufferRegion(readback.Get(), 0, upload.Get(), 0, Payload);
        }

        batch.finish();
        void* output = nullptr;
        check(readback->Map(0, &payload, &output), "Map readback");
        Bytes result{};
        std::memcpy(result.data(), output, result.size());
        readback->Unmap(0, &empty);
        if (result != input) throw std::runtime_error("Residency copy did not preserve data");
        return result;
    }

    UINT64 last_fence() const { return batch.last_fence(); }

private:
    DirectBatch batch;
    ComPtr<ID3D12Resource> upload;
    ComPtr<ID3D12Resource> readback;
};

static void run(const Hardware& hardware, IDXGIAdapter3* adapter, bool resident, const Bytes& input) {
    const auto& device = hardware.device;
    const auto before = query(adapter);
    if (resident && !local_has_space(before, AllocationBytes))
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


static void run_session(const Hardware& hardware, IDXGIAdapter3* adapter, bool watch, unsigned requests) {
    const auto& device = hardware.device;
    Transfer transfer(device.Get());
    ComPtr<ID3D12Resource> local;
    bool active = false;
    Bytes last_local{};
    std::optional<BudgetObserver> observer;
    if (watch) observer.emplace(adapter);
    std::printf("VUMA-RESIDENCY-SESSION/2\n%u\n", unsigned(hardware.debug_layer));
    for (unsigned step = 0; step < requests; ++step) {
        if (observer) std::printf("%s\n", observer->wait(150));
        print_budget(query(adapter));
        if (std::fflush(stdout) != 0) throw std::runtime_error("Cannot report DXGI budget");
        const int command = std::fgetc(stdin);
        Bytes input{};
        if ((command != 'R' && command != 'S') ||
            std::fread(input.data(), 1, input.size(), stdin) != input.size() || std::ferror(stdin))
            throw std::runtime_error("Expected a complete residency request");
        const bool resident = command == 'R';
        if (resident && !local_has_space(query(adapter), AllocationBytes))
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
static void run_pair(const Hardware& hardware, IDXGIAdapter3* adapter, unsigned requests) {
    const auto& device = hardware.device;
    Transfer transfer(device.Get());
    struct Slot {
        ComPtr<ID3D12Resource> local;
        Bytes last{};
        bool active = false;
    };
    std::array<Slot, 2> slots{};
    std::printf("VUMA-RESIDENCY-PAIR/1\n%u\n", unsigned(hardware.debug_layer));
    for (unsigned index = 0; index < requests; ++index) {
        print_budget(query(adapter));
        if (std::fflush(stdout) != 0) throw std::runtime_error("Cannot report pair budget");
        const int id = std::fgetc(stdin);
        // EOF at a request boundary cancels the remaining work. An incomplete
        // request after the slot byte still fails validation.
        if (id == EOF && !std::ferror(stdin)) return;
        const int mode = std::fgetc(stdin);
        const int mask = std::fgetc(stdin);
        Bytes input{};
        if (id < 0 || id >= int(slots.size()) || (mode != 'R' && mode != 'S') ||
            (mask != 0 && (mode != 'R' || mask != (1 << (1 - id)))) ||
            std::fread(input.data(), 1, input.size(), stdin) != input.size() || std::ferror(stdin))
            throw std::runtime_error("Invalid residency pair request");
        Slot& slot = slots[id];
        Slot& other = slots[1 - id];
        const char* action = "none";
        std::array<Bytes, 2> output{};
        size_t count = 0;
        if (mode == 'R') {
            if (mask) {
                if (!other.active) throw std::runtime_error("Pair victim is not resident");
                ID3D12Pageable* objects[]{other.local.Get()};
                check(device->Evict(1, objects), "Evict completed pair buffer");
                other.active = false;
            }
            if (!local_has_space(query(adapter), slot.active ? 0 : AllocationBytes))
                throw std::runtime_error("Local budget declined before pair placement");
            if (!slot.local) {
                slot.local = buffer(device.Get(), D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON,
                                    D3D12_RESOURCE_FLAG_NONE);
                slot.active = true;
                action = "create";
            } else if (!slot.active) {
                ID3D12Pageable* objects[]{slot.local.Get()};
                check(device->MakeResident(1, objects), "Restore completed pair buffer");
                slot.active = true;
                action = "restore";
                output[count++] = transfer.copy(slot.local.Get(), slot.last, false);
            }
            slot.last = input;
        }
        output[count++] = transfer.copy(mode == 'R' ? slot.local.Get() : nullptr, input);
        if (hardware.debug_layer) validate_debug_messages(device.Get());
        if (std::printf("%d %c %s %d %llu\n", id, mode, action, mask, transfer.last_fence()) < 0 ||
            std::fwrite(output.data(), sizeof(Bytes), count, stdout) != count || std::fflush(stdout) != 0)
            throw std::runtime_error("Cannot report pair residency stage");
    }
    if (std::fgetc(stdin) != EOF || std::ferror(stdin)) throw std::runtime_error("Unexpected pair request");
}

int wmain(int argc, wchar_t** argv) {
    try {
        if (argc < 2 || argc > 3) throw std::runtime_error("Expected a residency mode and optional session length");
        const std::wstring_view mode = argv[1];
        const bool pair = mode == L"--pair-session";
        const bool session = pair || mode == L"--session" || mode == L"--watch-session";
        unsigned requests = 5;
        if (argc == 3) {
            unsigned count = 0;
            const std::wstring_view length = argv[2];
            if (!session || length.empty() || length.size() > 2)
                throw std::runtime_error("Invalid residency session length");
            for (const auto digit : length) {
                if (digit < L'0' || digit > L'9') throw std::runtime_error("Invalid residency session length");
                count = count * 10 + unsigned(digit - L'0');
            }
            if (!count || count > 32) throw std::runtime_error("Invalid residency session length");
            requests = count;
        }
        const auto hardware = select_hardware();
        ComPtr<IDXGIAdapter3> adapter;
        check(hardware.dxgi.As(&adapter), "Query IDXGIAdapter3");
        if (_setmode(_fileno(stdout), _O_BINARY) < 0) throw std::runtime_error("Cannot configure stdout");
        if (mode == L"--query") {
            std::printf("VUMA-BUDGET/1\n");
            print_budget(query(adapter.Get()));
        } else if (session) {
            if (_setmode(_fileno(stdin), _O_BINARY) < 0) throw std::runtime_error("Cannot configure stdin");
            if (pair) run_pair(hardware, adapter.Get(), requests);
            else run_session(hardware, adapter.Get(), mode == L"--watch-session", requests);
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
