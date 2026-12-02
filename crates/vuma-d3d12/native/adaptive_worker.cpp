// SPDX-License-Identifier: MPL-2.0

#include "budget.hpp"
#include "direct_batch.hpp"
#include <fcntl.h>
#include <io.h>
#include <string_view>

static void run(const Hardware& hardware, unsigned pinned, const std::array<Bytes, 3>& input) {
    const auto& device = hardware.device;
    ComPtr<IDXGIAdapter3> adapter;
    check(hardware.dxgi.As(&adapter), "Query IDXGIAdapter3");
    if (!local_has_space(query(adapter.Get()), 2 * AllocationBytes))
        throw std::runtime_error("Insufficient local headroom for the adaptive test");

    const auto local_buffer = [&] {
        return buffer(device.Get(), D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON,
                      D3D12_RESOURCE_FLAG_NONE);
    };
    std::array<ComPtr<ID3D12Resource>, 3> local{local_buffer(), local_buffer(), nullptr};
    const auto upload = buffer(device.Get(), D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                               D3D12_RESOURCE_FLAG_NONE, 3 * Payload);
    const auto readback = buffer(device.Get(), D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                                 D3D12_RESOURCE_FLAG_NONE, 2 * Payload);
    void* bytes = nullptr;
    const D3D12_RANGE empty{0, 0};
    const D3D12_RANGE written{0, 3 * Payload};
    const D3D12_RANGE read_span{0, 2 * Payload};
    check(upload->Map(0, &empty, &bytes), "Map upload");
    std::memcpy(bytes, input.data(), 3 * Payload);
    upload->Unmap(0, &written);

    DirectBatch batch(device.Get(), 10000);
    auto* list = batch.commands();

    const auto record = [&](unsigned resource, unsigned output, bool write) {
        auto* data = local[resource].Get();
        if (write) {
            transition(list, data, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
            list->CopyBufferRegion(data, 0, upload.Get(), resource * Payload, Payload);
            transition(list, data, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE);
        } else {
            transition(list, data, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
        }
        list->CopyBufferRegion(readback.Get(), output * Payload, data, 0, Payload);
        transition(list, data, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
    };
    std::array<Bytes, 6> output{};
    const auto finish = [&](unsigned stage) {
        batch.finish();
        void* mapped = nullptr;
        check(readback->Map(0, &read_span, &mapped), "Map readback");
        std::memcpy(output[2 * stage].data(), mapped, Payload);
        std::memcpy(output[2 * stage + 1].data(), static_cast<unsigned char*>(mapped) + Payload, Payload);
        readback->Unmap(0, &empty);
    };


    record(0, 0, true);
    record(1, 1, true);
    finish(0);
    std::printf("VUMA-ADAPTIVE/2\n%u 1\n", unsigned(hardware.debug_layer));
    print_budget(query(adapter.Get()));
    if (std::fflush(stdout) != 0) throw std::runtime_error("Cannot report the admission budget");
    const int choice = std::fgetc(stdin);
    const bool staged = choice == 'S';
    const bool evict = choice == int('0' + (1 - pinned));
    if ((!staged && !evict && choice != 'A') || std::fgetc(stdin) != EOF || std::ferror(stdin))
        throw std::runtime_error("Invalid admission decision");
    const auto victim = 1 - pinned;

    batch.reopen();
    if (staged) {
        list->CopyBufferRegion(readback.Get(), 0, upload.Get(), 2 * Payload, Payload);
    } else {
        if (evict) {
            ID3D12Pageable* evicted[]{local[victim].Get()};
            check(device->Evict(1, evicted), "Evict selected completed buffer");
        }
        if (!local_has_space(query(adapter.Get()), AllocationBytes))
            throw std::runtime_error("Insufficient budget for newcomer");
        local[2] = local_buffer();
        record(2, 0, true);
    }
    record(pinned, 1, false);
    finish(1);

    if (evict) {
        ID3D12Pageable* newest[]{local[2].Get()};
        ID3D12Pageable* evicted[]{local[victim].Get()};
        check(device->Evict(1, newest), "Evict completed newcomer");
        if (!local_has_space(query(adapter.Get()), AllocationBytes))
            throw std::runtime_error("Insufficient budget for restoration");
        check(device->MakeResident(1, evicted), "Restore selected buffer");
    }
    batch.reopen();
    record(0, 0, false);
    record(1, 1, false);
    finish(2);

    if (hardware.debug_layer) validate_debug_messages(device.Get());
    std::printf("VUMA-ADAPTIVE-RESULT/2 %c 3\n", choice);
    if (std::fwrite(output.data(), sizeof(Bytes), output.size(), stdout) != output.size() || std::fflush(stdout) != 0)
        throw std::runtime_error("Cannot write adaptive results");
}

int wmain(int argc, wchar_t** argv) {
    try {
        if (argc != 2) throw std::runtime_error("Expected pinned buffer index");
        const std::wstring_view argument = argv[1];
        if (argument != L"0" && argument != L"1") throw std::runtime_error("Invalid pinned buffer index");
        std::array<Bytes, 3> input{};
        if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0 ||
            std::fread(input.data(), sizeof(Bytes), input.size(), stdin) != input.size() || std::ferror(stdin))
            throw std::runtime_error("Invalid adaptive input");
        run(select_hardware(), argument == L"0" ? 0u : 1u, input);
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
