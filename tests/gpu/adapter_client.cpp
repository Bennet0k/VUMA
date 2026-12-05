// SPDX-License-Identifier: MPL-2.0

#include "../../crates/vuma-adapter/include/vuma_adapter.h"
#include <windows.h>
#include <array>
#include <cstdio>
#include <cstring>
#include <string_view>
#include <string>
#include "../../crates/vuma-d3d12/native/direct_batch.hpp"

template <class Function>
Function load(HMODULE dll, const char* name) {
    auto symbol = GetProcAddress(dll, name);
    Function function = nullptr;
    static_assert(sizeof(function) == sizeof(symbol));
    std::memcpy(&function, &symbol, sizeof(function));
    return function;
}

static int utf8(const wchar_t* path, std::array<char, 32769>& output) {
    return WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, path, -1,
                               output.data(), static_cast<int>(output.size()), nullptr, nullptr);
}

static bool verify_queue(HMODULE dll, const wchar_t* worker_path, const char* shader, size_t shader_length,
                         uint32_t mode, bool fail_second) {
    const auto open = load<decltype(&vuma_adapter_queue_open)>(dll, "vuma_adapter_queue_open");
    const auto transform = load<decltype(&vuma_adapter_queue_transform)>(dll, "vuma_adapter_queue_transform");
    const auto close = load<decltype(&vuma_adapter_queue_close)>(dll, "vuma_adapter_queue_close");
    const auto reference = load<decltype(&vuma_adapter_transform)>(dll, "vuma_adapter_transform");
    if (!open || !transform || !close || !reference) return false;
    std::array<char, 32769> worker{};
    const int worker_length = utf8(worker_path, worker);
    if (worker_length <= 1) return false;
    uint64_t handle = 0;
    if (open(mode, reinterpret_cast<const uint8_t*>(worker.data()), static_cast<size_t>(worker_length - 1),
             reinterpret_cast<const uint8_t*>(shader), shader_length, &handle) != VUMA_OK || !handle)
        return false;
    std::array<uint8_t, VUMA_QUEUE_BATCH_BYTES> actual{};
    for (size_t i = 0; i < actual.size(); ++i) actual[i] = static_cast<uint8_t>(i * 13 + i / VUMA_BUFFER_BYTES);
    const vuma_queue_receipt untouched{777, 888, 999};
    for (unsigned step = 1; step <= 3; ++step) {
        vuma_queue_receipt receipt = untouched;
        auto expected = actual;
        for (size_t offset = 0; offset < expected.size(); offset += VUMA_BUFFER_BYTES) {
            if (reference(expected.data() + offset, VUMA_BUFFER_BYTES, VUMA_REFERENCE, nullptr, 0, nullptr, 0) != VUMA_OK)
                return false;
        }
        const auto before = actual;
        const auto result = transform(handle, actual.data(), actual.size(), &receipt);
        if (fail_second && step == 2) {
            if (result != VUMA_HARDWARE_ERROR || actual != before ||
                std::memcmp(&receipt, &untouched, sizeof(receipt)) != 0) return false;
        } else {
            const bool restarted = fail_second && step == 3;
            const auto sequence = restarted ? 1u : step;
            if (result != VUMA_OK || actual != expected || receipt.generation != (restarted ? 2u : 1u) ||
                receipt.copy_fence != 4 * sequence || receipt.compute_fence != 2 * sequence) return false;
        }
    }
    const auto before_close = actual;
    auto receipt = untouched;
    return close(handle) == VUMA_OK && close(handle) == VUMA_INVALID_ARGUMENT &&
           transform(handle, actual.data(), actual.size(), &receipt) == VUMA_INVALID_ARGUMENT &&
           actual == before_close && std::memcmp(&receipt, &untouched, sizeof(receipt)) == 0;
}

static bool verify_residency(HMODULE dll, const wchar_t* worker_path, uint32_t mode) {
    static_assert(sizeof(vuma_residency_request) == 4112);
    static_assert(sizeof(vuma_residency_receipt) == 40);
    const auto run = load<decltype(&vuma_adapter_residency_pair)>(dll, "vuma_adapter_residency_pair");
    std::array<char, 32769> worker{};
    const int length = utf8(worker_path, worker);
    if (!run || length <= 1) return false;
    const auto* path = reinterpret_cast<const uint8_t*>(worker.data());
    std::array<vuma_residency_request, 4> requests{};
    std::array<vuma_residency_receipt, 4> receipts{};
    for (size_t i = 0; i < requests.size(); ++i) {
        requests[i].slot = i == 1 ? 1u : 0u;
        requests[i].local_cap = i == 2 ? 0 : 65536;
        for (size_t j = 0; j < VUMA_BUFFER_BYTES; ++j)
            requests[i].bytes[j] = static_cast<uint8_t>((j * (i + 2) + i) % 251);
    }
    const auto input = requests;
    std::memset(receipts.data(), 0x5a, sizeof(receipts));
    const auto before = receipts;
    const uint8_t missing[]{'?', ':'};
    if (run(mode, missing, sizeof(missing), requests.data(), requests.size(), receipts.data()) != VUMA_HARDWARE_ERROR ||
        std::memcmp(receipts.data(), before.data(), sizeof(receipts)) != 0) return false;
    requests.back().slot = 2;
    if (run(mode, path, length - 1, requests.data(), requests.size(), receipts.data()) != VUMA_INVALID_ARGUMENT ||
        std::memcmp(receipts.data(), before.data(), sizeof(receipts)) != 0) return false;
    requests.back().slot = input.back().slot;
    if (run(mode, path, length - 1, requests.data(), requests.size(), receipts.data()) != VUMA_OK ||
        std::memcmp(requests.data(), input.data(), sizeof(requests)) != 0) return false;
    const std::array<uint64_t, 4> fences{1, 2, 3, 5};
    const std::array<uint32_t, 4> masks{0, 1, 0, 2};
    for (size_t i = 0; i < receipts.size(); ++i) {
        const auto& receipt = receipts[i];
        if (receipt.fence != fences[i] || receipt.slot != input[i].slot || receipt.local_budget == 0 ||
            receipt.evicted_mask != masks[i] || receipt.restored != static_cast<uint32_t>(i == 3) ||
            receipt.placement != static_cast<uint32_t>(i == 2 ? VUMA_RESIDENCY_STAGED : VUMA_RESIDENCY_LOCAL)) return false;
    }
    return true;
}

struct SharedClient {
    std::wstring resource, producer, consumer;
    Bytes expected;
    unsigned calls = 0;
    bool complete = true;
};

template <typename T>
static ComPtr<T> open_client_object(ID3D12Device* device, const std::wstring& name) {
    HANDLE handle = nullptr;
    check(device->OpenSharedHandleByName(name.c_str(), GENERIC_ALL, &handle), "Open client handle");
    ComPtr<T> object;
    const HRESULT status = device->OpenSharedHandle(handle, IID_PPV_ARGS(&object));
    CloseHandle(handle);
    check(status, "Import client object");
    return object;
}

static uint32_t consume_shared(uintptr_t context, uint64_t ready, uint64_t size) {
    auto& client = *reinterpret_cast<SharedClient*>(context);
    ++client.calls;
    try {
        if (size != 65536 || !ready) return 1;
        const auto hardware = select_hardware();
        auto* device = hardware.device.Get();
        const auto source = open_client_object<ID3D12Resource>(device, client.resource);
        const auto producer = open_client_object<ID3D12Fence>(device, client.producer);
        const auto consumer = open_client_object<ID3D12Fence>(device, client.consumer);
        if (producer->GetCompletedValue() != ready) return 1;
        const auto destination = buffer(device, D3D12_HEAP_TYPE_READBACK,
                                         D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE);
        DirectBatch batch(device);
        auto* list = batch.commands();
        transition(list, source.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
        list->CopyBufferRegion(destination.Get(), 0, source.Get(), 0, Payload);
        transition(list, source.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
        batch.finish();
        void* bytes = nullptr;
        const D3D12_RANGE span{0, Payload}, empty{0, 0};
        check(destination->Map(0, &span, &bytes), "Map client allocation readback");
        const bool valid = std::memcmp(bytes, client.expected.data(), client.expected.size()) == 0;
        destination->Unmap(0, &empty);
        if (!valid) return 1;
        if (hardware.debug_layer) validate_debug_messages(device);
        if (client.complete) check(consumer->Signal(ready), "Signal client completion");
        return 0;
    } catch (const std::exception&) {
        return 1;
    }
}

static uint32_t consume_heap(uintptr_t context, uint64_t ready, uint64_t size) {
    auto& client = *reinterpret_cast<SharedClient*>(context);
    ++client.calls;
    try {
        constexpr UINT64 overlap = D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT;
        constexpr UINT64 large_heap = 64 * 1024 * 1024;
        if (ready != 1 || (size != 3 * overlap && size != large_heap)) return 1;
        const auto second_width = size == large_heap ? overlap : 2 * overlap;
        const auto shared_offset = size - second_width;
        const auto hardware = select_hardware();
        auto* device = hardware.device.Get();
        const auto done = open_client_object<ID3D12Fence>(device, client.consumer);
        {
            const auto heap = open_client_object<ID3D12Heap>(device, client.resource);
            if (heap->GetDesc().SizeInBytes != size) return 1;
            const auto first_desc = buffer_desc(shared_offset + overlap, D3D12_RESOURCE_FLAG_NONE);
            const auto second_desc = buffer_desc(second_width, D3D12_RESOURCE_FLAG_NONE);
            ComPtr<ID3D12Resource> first, second;
            check(device->CreatePlacedResource(heap.Get(), 0, &first_desc, D3D12_RESOURCE_STATE_COMMON,
                                              nullptr, IID_PPV_ARGS(&first)), "Place first native buffer");
            check(device->CreatePlacedResource(heap.Get(), shared_offset, &second_desc, D3D12_RESOURCE_STATE_COMMON,
                                              nullptr, IID_PPV_ARGS(&second)), "Place second native buffer");
            const auto upload = buffer(device, D3D12_HEAP_TYPE_UPLOAD,
                                       D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_RESOURCE_FLAG_NONE, overlap);
            const auto readback = buffer(device, D3D12_HEAP_TYPE_READBACK,
                                         D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE, overlap);
            const D3D12_RANGE empty{0, 0}, span{0, overlap};
            void* mapped = nullptr;
            check(upload->Map(0, &empty, &mapped), "Map native heap upload");
            // Repeat the client's deterministic pattern across the entire shared range.
            for (size_t i = 0; i < overlap; i += client.expected.size())
                std::memcpy(static_cast<uint8_t*>(mapped) + i, client.expected.data(), client.expected.size());
            upload->Unmap(0, &span);
            DirectBatch queue(device);
            auto* list = queue.commands();
            transition(list, first.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
            list->CopyBufferRegion(first.Get(), shared_offset, upload.Get(), 0, overlap);
            transition(list, first.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON);
            queue.finish();
            first.Reset();
            queue.reopen();
            transition(list, second.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
            list->CopyBufferRegion(readback.Get(), 0, second.Get(), 0, overlap);
            transition(list, second.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
            queue.finish();
            check(readback->Map(0, &span, &mapped), "Map native heap readback");
            bool matches = true;
            for (size_t i = 0; i < overlap && matches; i += client.expected.size())
                matches = std::memcmp(static_cast<const uint8_t*>(mapped) + i,
                                      client.expected.data(), client.expected.size()) == 0;
            readback->Unmap(0, &empty);
            if (!matches) return 1;
        }
        if (hardware.debug_layer) validate_debug_messages(device);
        check(done->Signal(ready), "Confirm native heap retirement");
        return 0;
    } catch (const std::exception&) {
        return 1;
    }
}

static bool verify_shared_allocation(HMODULE dll, const wchar_t* worker_path, uint32_t mode) {
    const auto run = load<decltype(&vuma_adapter_shared_allocate)>(dll, "vuma_adapter_shared_allocate");
    std::array<char, 32769> worker{};
    const int length = utf8(worker_path, worker);
    if (!run || length <= 1) return false;
    const auto base = std::wstring(L"Local\\VUMA-C-client-") + std::to_wstring(GetCurrentProcessId()) +
                      L"-" + std::to_wstring(GetTickCount64());
    SharedClient client{base + L"-buffer", base + L"-ready", base + L"-done", {}};
    for (size_t i = 0; i < client.expected.size(); ++i)
        client.expected[i] = static_cast<uint8_t>((i * 13 + 19) % 251);
    const auto as_utf8 = [](const std::wstring& value) {
        std::array<char, 32769> data{};
        const int length = utf8(value.c_str(), data);
        return length > 1 ? std::string(data.data(), static_cast<size_t>(length - 1)) : std::string{};
    };
    const auto resource = as_utf8(client.resource);
    const auto producer = as_utf8(client.producer);
    const auto consumer = as_utf8(client.consumer);
    const auto name = [](const std::string& value) {
        return vuma_shared_name{reinterpret_cast<const uint8_t*>(value.data()), value.size()};
    };
    vuma_shared_request request{
        {reinterpret_cast<const uint8_t*>(worker.data()), static_cast<size_t>(length - 1)},
        name(resource), name(producer), name(consumer), client.expected.data(), client.expected.size(), 0
    };
    const auto context = reinterpret_cast<uintptr_t>(&client);
    if (run(mode, &request, consume_shared, context) != VUMA_BUDGET_DENIED || client.calls != 0) return false;
    request.local_cap = 65536;
    client.complete = false;
    if (run(mode, &request, consume_shared, context) != VUMA_HARDWARE_ERROR || client.calls != 1) return false;
    client.complete = true;
    if (run(mode, &request, consume_shared, context) != VUMA_OK || client.calls != 2) return false;
    const auto pool_open = load<decltype(&vuma_adapter_shared_pool_open)>(dll, "vuma_adapter_shared_pool_open");
    const auto pool_used = load<decltype(&vuma_adapter_shared_pool_used)>(dll, "vuma_adapter_shared_pool_used");
    const auto pool_close = load<decltype(&vuma_adapter_shared_pool_close)>(dll, "vuma_adapter_shared_pool_close");
    const auto open = load<decltype(&vuma_adapter_shared_buffer_open)>(dll, "vuma_adapter_shared_buffer_open");
    const auto reuse = load<decltype(&vuma_adapter_shared_buffer_reuse)>(dll, "vuma_adapter_shared_buffer_reuse");
    const auto close = load<decltype(&vuma_adapter_shared_buffer_close)>(dll, "vuma_adapter_shared_buffer_close");
    if (!pool_open || !pool_used || !pool_close || !open || !reuse || !close) return false;
    uint64_t pool = 0, handle = 0, ready = 0, bytes = 0;
    if (pool_open(65536, &pool) != VUMA_OK ||
        open(pool, &request, &handle, &ready) != VUMA_OK || ready != 1 ||
        pool_used(pool, &bytes) != VUMA_OK || bytes != 65536 ||
        pool_close(pool) != VUMA_BUSY) return false;
    SharedClient second{base + L"-second-buffer", base + L"-second-ready",
                        base + L"-second-done", client.expected};
    const auto second_resource = as_utf8(second.resource);
    const auto second_producer = as_utf8(second.producer);
    const auto second_consumer = as_utf8(second.consumer);
    auto second_request = request;
    second_request.resource = name(second_resource);
    second_request.producer = name(second_producer);
    second_request.consumer = name(second_consumer);
    uint64_t denied_handle = 77, denied_ready = 88;
    if (open(pool, &second_request, &denied_handle, &denied_ready) != VUMA_BUDGET_DENIED ||
        denied_handle != 77 || denied_ready != 88 ||
        pool_used(pool, &bytes) != VUMA_OK || bytes != 65536 ||
        consume_shared(context, ready, bytes) != 0 ||
        reuse(handle, &ready) != VUMA_OK || ready != 2 ||
        consume_shared(context, ready, bytes) != 0 || close(handle) != VUMA_OK ||
        close(handle) != VUMA_INVALID_ARGUMENT ||
        pool_used(pool, &bytes) != VUMA_OK || bytes != 0) return false;
    if (open(pool, &second_request, &handle, &ready) != VUMA_OK || ready != 1 ||
        consume_shared(reinterpret_cast<uintptr_t>(&second), ready, 65536) != 0 ||
        close(handle) != VUMA_OK || pool_used(pool, &bytes) != VUMA_OK ||
        bytes != 0 || pool_close(pool) != VUMA_OK) return false;
    std::puts("native persistent buffer | distinct_second_request=admitted_after_retirement");
    if (pool_open(65536, &pool) != VUMA_OK ||
        open(pool, &request, &handle, &ready) != VUMA_OK || ready != 1) return false;
    uint64_t unchanged = 99;
    if (reuse(handle, &unchanged) != VUMA_HARDWARE_ERROR || unchanged != 99 ||
        pool_used(pool, &bytes) != VUMA_OK || bytes != 65536 ||
        pool_close(pool) != VUMA_BUSY || close(handle) == VUMA_OK ||
        close(handle) != VUMA_INVALID_ARGUMENT ||
        pool_used(pool, &bytes) != VUMA_OK || bytes != 65536 ||
        pool_close(pool) != VUMA_BUSY) return false;
    std::puts("native persistent buffer | missing_fence=rejected | pool_charge=retained");
    if (pool_open(65536, &pool) != VUMA_OK ||
        open(pool, &request, &handle, &ready) != VUMA_OK || ready != 1 ||
        close(handle) != VUMA_HARDWARE_ERROR ||
        close(handle) != VUMA_INVALID_ARGUMENT ||
        pool_used(pool, &bytes) != VUMA_OK || bytes != 65536 ||
        pool_close(pool) != VUMA_BUSY) return false;
    std::puts("native persistent buffer | direct_close_without_fence=verified");
    std::puts("native persistent buffer | handoffs=2 | pool_charge=released | stale_handle=rejected");
    const auto allocate_heap = load<decltype(&vuma_adapter_shared_heap_allocate)>(
        dll, "vuma_adapter_shared_heap_allocate");
    if (!allocate_heap || pool_open(196608, &pool) != VUMA_OK) return false;
    const std::array<vuma_placed_buffer, 2> placements{{{0, 131072}, {65536, 131072}}};
    vuma_shared_heap_request heap_request{
        request.worker, request.resource, request.consumer, placements.data(), placements.size(), 196607
    };
    const auto calls_before_heap = client.calls;
    if (allocate_heap(mode, pool, &heap_request, consume_heap, context) != VUMA_BUDGET_DENIED ||
        client.calls != calls_before_heap ||
        pool_used(pool, &bytes) != VUMA_OK || bytes != 0) return false;
    heap_request.local_cap = 196608;
    if (allocate_heap(mode, pool, &heap_request, consume_heap, context) != VUMA_OK ||
        client.calls != calls_before_heap + 1 ||
        pool_used(pool, &bytes) != VUMA_OK || bytes != 0 || pool_close(pool) != VUMA_OK) return false;
    std::puts("native shared heap | placement_verified | budget_denied | retirement_verified");
    const auto heap_open = load<decltype(&vuma_adapter_shared_heap_open)>(dll, "vuma_adapter_shared_heap_open");
    const auto heap_close = load<decltype(&vuma_adapter_shared_heap_close)>(dll, "vuma_adapter_shared_heap_close");
    if (!heap_open || !heap_close || pool_open(196608, &pool) != VUMA_OK ||
        heap_open(pool, &heap_request, &handle, &bytes) != VUMA_OK || bytes != 196608 ||
        pool_close(pool) != VUMA_BUSY || consume_heap(context, 1, bytes) != 0 ||
        heap_close(handle) != VUMA_OK || heap_close(handle) != VUMA_INVALID_ARGUMENT ||
        pool_used(pool, &bytes) != VUMA_OK || bytes != 0 || pool_close(pool) != VUMA_OK) return false;
    std::puts("native persistent heap | placement_after_open | alias_bytes_verified=65536 | retirement_verified | stale_handle_rejected");
    constexpr uint64_t large = 64 * 1024 * 1024;
    constexpr uint64_t page = D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT;
    const std::array<vuma_placed_buffer, 2> large_placements{{{0, large}, {large - page, page}}};
    heap_request.placements = large_placements.data();
    heap_request.local_cap = large;
    if (pool_open(large, &pool) != VUMA_OK ||
        heap_open(pool, &heap_request, &handle, &bytes) != VUMA_OK || bytes != large ||
        pool_used(pool, &bytes) != VUMA_OK || bytes != large ||
        consume_heap(context, 1, bytes) != 0 || heap_close(handle) != VUMA_OK ||
        pool_used(pool, &bytes) != VUMA_OK || bytes != 0 || pool_close(pool) != VUMA_OK) return false;
    std::puts("native persistent heap | heap_bytes=67108864 | aliased_tail_verified=65536 | retirement_verified");
    return true;
}

struct GroupShader {
    decltype(&vuma_adapter_shared_read) read;
    const vuma_shared_shader_session& request;
    uint32_t mode;
    Hardware hardware;
    WorkloadPipeline pipeline;
    DirectBatch queue;

    GroupShader(decltype(read) read_export, const vuma_shared_shader_session& session,
                uint32_t selected_mode, const wchar_t* shader)
        : read(read_export), request(session), mode(selected_mode), hardware(select_hardware()),
          pipeline(workload_pipeline(hardware.device.Get(), shader)), queue(hardware.device.Get()) {}
};

struct LiveClient {
    std::array<SharedClient, 2> buffers;
    std::array<uint32_t, 4> requests{0, 1, 0, 1};
    size_t cursor = 0;
    DWORD thread = GetCurrentThreadId();
    GroupShader* group = nullptr;
};

static uint32_t next_live_slot(uintptr_t context) {
    auto& client = *reinterpret_cast<LiveClient*>(context);
    if (client.thread != GetCurrentThreadId()) return 8;
    return client.cursor < client.requests.size() ? client.requests[client.cursor] : UINT32_MAX;
}

static uint32_t use_live_slot(uintptr_t context, uint32_t slot, uint64_t ready) {
    auto& client = *reinterpret_cast<LiveClient*>(context);
    if (client.thread != GetCurrentThreadId() || client.cursor >= client.requests.size() ||
        slot != client.requests[client.cursor] || slot >= client.buffers.size() ||
        ready != client.buffers[slot].calls + 1)
        return 1;
    auto& buffer = client.buffers[slot];
    const auto result = consume_shared(reinterpret_cast<uintptr_t>(&buffer), ready, 65536);
    if (result == 0) ++client.cursor;
    return result;
}

static uint32_t next_live_group(uintptr_t context) {
    auto& client = *reinterpret_cast<LiveClient*>(context);
    return client.cursor < client.requests.size() ? 3u : 0u;
}

static uint32_t use_live_group(uintptr_t context, const vuma_shared_shader_member* members, size_t count) {
    if (count != 2 || members[0].slot != 0 || members[1].slot != 1 ||
        members[0].reserved != 0 || members[1].reserved != 0) return 1;
    auto& client = *reinterpret_cast<LiveClient*>(context);
    if (!client.group || client.thread != GetCurrentThreadId() ||
        client.cursor + count > client.requests.size()) return 1;
    auto& group = *client.group;
    auto* device = group.hardware.device.Get();
    try {
        std::array<ComPtr<ID3D12Resource>, 2> resources;
        std::array<ComPtr<ID3D12Fence>, 2> done;
        if (group.queue.last_fence()) group.queue.reopen();
        auto* list = group.queue.commands();
        list->SetPipelineState(group.pipeline.pipeline.Get());
        for (size_t i = 0; i < count; ++i) {
            auto& state = client.buffers[i];
            if (members[i].ready != state.calls + 1) return 1;
            const auto producer = open_client_object<ID3D12Fence>(device, state.producer);
            if (producer->GetCompletedValue() != members[i].ready) return 1;
            resources[i] = open_client_object<ID3D12Resource>(device, state.resource);
            done[i] = open_client_object<ID3D12Fence>(device, state.consumer);
            transition(list, resources[i].Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
            record_workload(list, resources[i].Get(), group.pipeline.root.Get());
            transition(list, resources[i].Get(), D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
        }
        group.queue.finish();
        if (group.hardware.debug_layer) validate_debug_messages(device);
        for (size_t i = 0; i < count; ++i) {
            check(done[i]->Signal(members[i].ready), "Signal grouped shader completion");
            resources[i].Reset();
            done[i].Reset();
            const auto& descriptor = group.request.buffers[i];
            vuma_shared_read_request read_request{
                group.request.worker, descriptor.resource, descriptor.consumer, members[i].ready, 0
            };
            Bytes output{};
            output.fill(0x5a);
            const auto before = output;
            read_request.offset = UINT64_MAX;
            if (group.read(group.mode, &read_request, output.data(), output.size()) != VUMA_INVALID_ARGUMENT ||
                output != before) return 1;
            read_request.offset = 0;
            if (group.read(group.mode, &read_request, output.data(), output.size()) != VUMA_OK) return 1;
            auto& state = client.buffers[i];
            for (size_t byte = 0; byte < 2048; ++byte) ++state.expected[byte];
            for (size_t byte = 1024; byte < 3072; ++byte) state.expected[byte] ^= 0xa5;
            if (output != state.expected) return 1;
            ++state.calls;
        }
        client.cursor += count;
        return 0;
    } catch (const std::exception&) {
        return 1;
    }
}

static bool verify_live_shader_residency(HMODULE dll, const wchar_t* worker_path,
                                         const wchar_t* shader, uint32_t mode) {
    const auto run = load<decltype(&vuma_adapter_shared_shader_live)>(dll, "vuma_adapter_shared_shader_live");
    std::array<char, 32769> worker{};
    const int length = utf8(worker_path, worker);
    if (!run || length <= 1) return false;
    const auto base = std::string("Local\\VUMA-C-live-") + std::to_string(GetCurrentProcessId()) + "-";
    LiveClient client{};
    std::array<std::array<std::string, 3>, 2> names;
    std::array<vuma_shared_shader_buffer, 2> buffers{};
    const auto name = [](const std::string& value) {
        return vuma_shared_name{reinterpret_cast<const uint8_t*>(value.data()), value.size()};
    };
    for (size_t slot = 0; slot < buffers.size(); ++slot) {
        const auto key = base + std::to_string(slot);
        auto& row = names[slot];
        row = {key + "-buffer", key + "-ready", key + "-done"};
        auto& buffer = client.buffers[slot];
        buffer.resource.assign(row[0].begin(), row[0].end());
        buffer.producer.assign(row[1].begin(), row[1].end());
        buffer.consumer.assign(row[2].begin(), row[2].end());
        buffer.expected.fill(static_cast<uint8_t>(31 + slot));
        buffers[slot] = {name(row[0]), name(row[1]), name(row[2]),
                         buffer.expected.data(), buffer.expected.size()};
    }
    vuma_shared_shader_session request{
        {reinterpret_cast<const uint8_t*>(worker.data()), static_cast<size_t>(length - 1)},
        buffers.data(), buffers.size(), 0
    };
    const auto context = reinterpret_cast<uintptr_t>(&client);
    if (run(&request, next_live_slot, use_live_slot, context) != VUMA_BUDGET_DENIED || client.cursor != 0)
        return false;
    request.local_cap = 65536;
    client.requests[0] = 8;
    if (run(&request, next_live_slot, use_live_slot, context) != VUMA_INVALID_ARGUMENT || client.cursor != 0)
        return false;
    client.requests[0] = 0;
    if (run(&request, next_live_slot, use_live_slot, context) != VUMA_OK || client.cursor != 4 ||
        client.buffers[0].calls != 2 || client.buffers[1].calls != 2)
        return false;
    std::puts("native live shader residency | slots=2 | handoffs=4 | budget_denied=verified");
    const auto run_groups = load<decltype(&vuma_adapter_shared_shader_groups)>(dll, "vuma_adapter_shared_shader_groups");
    const auto read = load<decltype(&vuma_adapter_shared_read)>(dll, "vuma_adapter_shared_read");
    if (!run_groups || !read) return false;
    client.cursor = 0;
    for (auto& buffer : client.buffers) buffer.calls = 0;
    if (run_groups(&request, next_live_group, use_live_group, context) != VUMA_BUDGET_DENIED ||
        client.cursor != 0) return false;
    const auto invalid_mask = +[](uintptr_t) -> uint32_t { return 4; };
    if (run_groups(&request, invalid_mask, use_live_group, context) != VUMA_INVALID_ARGUMENT ||
        client.cursor != 0) return false;
    request.local_cap = 2 * 65536;
    const std::array<Bytes, 2> seeds{client.buffers[0].expected, client.buffers[1].expected};
    for (size_t slot = 0; slot < buffers.size(); ++slot) buffers[slot].initial = seeds[slot].data();
    GroupShader group(read, request, mode, shader);
    if (mode == VUMA_D3D12_REQUIRE_DEBUG && !group.hardware.debug_layer) return false;
    client.group = &group;
    if (run_groups(&request, next_live_group, use_live_group, context) != VUMA_OK ||
        client.cursor != 4 || client.buffers[0].calls != 2 || client.buffers[1].calls != 2) return false;
    std::puts("native shader groups | groups=2 | dispatches=8 | VUMA_readback_bytes=16384 | budget_denied=verified | invalid_mask=verified");
    return true;
}

struct NativeTarget {
    std::array<std::wstring, 3> names;
    std::array<uint64_t, 7> receipts{};
    size_t count = 0;
    bool floating = false;
};

static uint32_t use_native_target(uintptr_t context, uint64_t ready) {
    auto& target = *reinterpret_cast<NativeTarget*>(context);
    if (target.count >= target.receipts.size()) return 1;
    target.receipts[target.count++] = ready;
    if (ready == 0) return 0;
    try {
        const auto hardware = select_hardware();
        auto* device = hardware.device.Get();
        const auto image = open_client_object<ID3D12Resource>(device, target.names[0]);
        const auto producer = open_client_object<ID3D12Fence>(device, target.names[1]);
        const auto consumer = open_client_object<ID3D12Fence>(device, target.names[2]);
        if (producer->GetCompletedValue() != ready || consumer->GetCompletedValue() != ready - 1) return 1;
        DirectBatch queue(device);
        auto* list = queue.commands();
        const auto desc = image->GetDesc();
        const auto format = target.floating ? DXGI_FORMAT_R32G32B32A32_FLOAT : DXGI_FORMAT_R8G8B8A8_UNORM;
        if (desc.Width != 8 || desc.Height != 8 || desc.Format != format ||
            !(desc.Flags & D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET)) return 1;
        if (ready == 1) {
            D3D12_DESCRIPTOR_HEAP_DESC views{};
            views.Type = D3D12_DESCRIPTOR_HEAP_TYPE_RTV;
            views.NumDescriptors = 1;
            ComPtr<ID3D12DescriptorHeap> heap;
            check(device->CreateDescriptorHeap(&views, IID_PPV_ARGS(&heap)), "Create native adapter RTV heap");
            const auto view = heap->GetCPUDescriptorHandleForHeapStart();
            device->CreateRenderTargetView(image.Get(), nullptr, view);
            const D3D12_RECT region{1, 2, 4, 6};
            const FLOAT clear[]{0.0f, 1.0f, 1.0f, 1.0f};
            transition(list, image.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_RENDER_TARGET);
            list->ClearRenderTargetView(view, clear, 1, &region);
            transition(list, image.Get(), D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COMMON);
            queue.finish();
        } else if (ready <= 4) {
            UINT64 total = 0;
            D3D12_PLACED_SUBRESOURCE_FOOTPRINT placed{};
            device->GetCopyableFootprints(&desc, 0, 1, 0, &placed, nullptr, nullptr, &total);
            const auto staging = buffer(device, D3D12_HEAP_TYPE_READBACK,
                                        D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE, total);
            D3D12_TEXTURE_COPY_LOCATION source{}, destination{};
            source.pResource = image.Get();
            source.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
            destination.pResource = staging.Get();
            destination.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
            destination.PlacedFootprint = placed;
            transition(list, image.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
            list->CopyTextureRegion(&destination, 0, 0, 0, &source, nullptr);
            transition(list, image.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
            queue.finish();
            const D3D12_RANGE span{0, total}, empty{0, 0};
            void* mapped = nullptr;
            check(staging->Map(0, &span, &mapped), "Read native adapter texture");
            bool matches = true;
            const std::array<uint8_t, 4> cyan{0, 255, 255, 255}, seed{23, 23, 23, 23};
            const std::array<float, 4> cyan_float{0, 1, 1, 1}, seed_float{0.25f, 0.25f, 0.25f, 0.25f};
            const size_t pixel_bytes = target.floating ? sizeof(seed_float) : sizeof(seed);
            for (size_t y = 0; y < 8; ++y) {
                for (size_t x = 0; x < 8; ++x) {
                    const bool inside = x >= 1 && x < 4 && y >= 2 && y < 6;
                    const void* expected = target.floating
                        ? static_cast<const void*>((inside ? cyan_float : seed_float).data())
                        : static_cast<const void*>((inside ? cyan : seed).data());
                    const auto* pixel = static_cast<const uint8_t*>(mapped) + placed.Offset +
                                        y * placed.Footprint.RowPitch + x * pixel_bytes;
                    if (std::memcmp(pixel, expected, pixel_bytes) != 0) matches = false;
                }
            }
            staging->Unmap(0, &empty);
            if (!matches) return 1;
        } else {
            return 1;
        }
        if (hardware.debug_layer) validate_debug_messages(device);
        check(consumer->Signal(ready), "Signal native texture completion");
        return 0;
    } catch (const std::exception&) {
        return 1;
    }
}

static bool verify_native_target(HMODULE dll, const wchar_t* worker_path, uint32_t mode, bool floating) {
    const auto symbol = floating ? "vuma_adapter_shared_render_target_rgba32f_cycle" :
                                  "vuma_adapter_shared_render_target_cycle";
    const auto run = load<decltype(&vuma_adapter_shared_render_target_cycle)>(dll, symbol);
    std::array<char, 32769> worker{};
    const int length = utf8(worker_path, worker);
    if (!run || length <= 1) return false;
    const auto key = std::string("Local\\VUMA-C-render-") + std::to_string(GetCurrentProcessId());
    const std::array<std::string, 3> names{key + "-image", key + "-ready", key + "-done"};
    NativeTarget target{};
    target.floating = floating;
    for (size_t slot = 0; slot < names.size(); ++slot)
        target.names[slot].assign(names[slot].begin(), names[slot].end());
    const auto name = [](const std::string& value) {
        return vuma_shared_name{reinterpret_cast<const uint8_t*>(value.data()), value.size()};
    };
    std::array<uint8_t, 256> seed{};
    seed.fill(23);
    std::array<float, 256> float_seed{};
    float_seed.fill(0.25f);
    const auto* initial = floating ? reinterpret_cast<const uint8_t*>(float_seed.data()) : seed.data();
    const auto bytes = floating ? sizeof(float_seed) : seed.size();
    vuma_shared_render_target_request request{
        {reinterpret_cast<const uint8_t*>(worker.data()), static_cast<size_t>(length - 1)},
        name(names[0]), name(names[1]), name(names[2]), 8, 8, initial, bytes, 0
    };
    const auto context = reinterpret_cast<uintptr_t>(&target);
    if (run(mode, &request, use_native_target, context) != VUMA_BUDGET_DENIED || target.count != 0)
        return false;
    request.local_cap = 65536;
    request.initial_length = bytes - 1;
    if (run(mode, &request, use_native_target, context) != VUMA_INVALID_ARGUMENT || target.count != 0)
        return false;
    request.initial_length = bytes;
    if (run(mode, &request, use_native_target, context) != VUMA_OK || target.count != 3 ||
        target.receipts != std::array<uint64_t, 7>{1, 0, 2})
        return false;
    std::printf("native %s target | restored_bytes=%zu | events=1,0,2 | budget_denied=verified\n",
                floating ? "RGBA32F" : "RGBA8", bytes);
    if (floating) {
        const auto run_cycles = load<decltype(&vuma_adapter_shared_render_target_rgba32f_cycles)>(
            dll, "vuma_adapter_shared_render_target_rgba32f_cycles");
        if (!run_cycles) return false;
        target.count = 0;
        if (run_cycles(mode, &request, 0, use_native_target, context) != VUMA_INVALID_ARGUMENT ||
            run_cycles(mode, &request, 33, use_native_target, context) != VUMA_INVALID_ARGUMENT ||
            target.count != 0) return false;
        if (run_cycles(mode, &request, 3, use_native_target, context) != VUMA_OK ||
            target.count != target.receipts.size() ||
            target.receipts != std::array<uint64_t, 7>{1, 0, 2, 0, 3, 0, 4}) return false;
        std::printf("native RGBA32F sequence | restored_bytes=%zu | migrations=3 | invalid_counts=rejected\n", bytes);
    }
    return true;
}

int wmain(int argc, wchar_t** argv) {
    if (argc < 5 || argc > 11) return 1;
    const auto dll = LoadLibraryW(argv[1]);
    if (!dll) return 2;
    const auto version = load<decltype(&vuma_adapter_abi_version)>(dll, "vuma_adapter_abi_version");
    const auto transform = load<decltype(&vuma_adapter_transform)>(dll, "vuma_adapter_transform");
    if (!version || !transform || version() != 1) return 3;

    std::array<char, 32769> worker{}, shader{};
    const int worker_size = utf8(argv[2], worker), shader_size = utf8(argv[3], shader);
    if (worker_size <= 1 || shader_size <= 1) return 4;
    std::array<uint8_t, VUMA_BUFFER_BYTES> input{};
    for (size_t i = 0; i < input.size(); ++i) input[i] = static_cast<uint8_t>(i * 13 + 19);
    auto actual = input;
    if (transform(actual.data(), actual.size() - 1, VUMA_REFERENCE, nullptr, 0, nullptr, 0)
        != VUMA_INVALID_ARGUMENT || actual != input) return 5;
    const auto shader_bytes = reinterpret_cast<const uint8_t*>(shader.data());
    const uint8_t missing[] = {'?', ':'};
    if (transform(actual.data(), actual.size(), VUMA_D3D12, missing, sizeof(missing),
                  shader_bytes, static_cast<size_t>(shader_size - 1)) != VUMA_HARDWARE_ERROR
        || actual != input) return 6;
    if (argc >= 6 && std::wstring_view(argv[5]) != L"-") {
        std::array<char, 32769> timeout_worker{};
        const int timeout_size = utf8(argv[5], timeout_worker);
        if (timeout_size <= 1) return 9;
        if (transform(actual.data(), actual.size(), VUMA_D3D12,
                      reinterpret_cast<const uint8_t*>(timeout_worker.data()),
                      static_cast<size_t>(timeout_size - 1), shader_bytes,
                      static_cast<size_t>(shader_size - 1)) != VUMA_HARDWARE_ERROR ||
            actual != input) return 10;
        std::puts("Unsignaled GPU fence left the caller buffer unchanged");
    }
    if (transform(actual.data(), actual.size(), VUMA_REFERENCE, nullptr, 0, nullptr, 0)
        != VUMA_OK || actual == input) return 7;
    const auto reference = actual;
    actual = input;
    const auto mode = argv[4][0] == L'1' ? VUMA_D3D12_REQUIRE_DEBUG : VUMA_D3D12;
    const auto code = transform(actual.data(), actual.size(), mode,
                                reinterpret_cast<const uint8_t*>(worker.data()),
                                static_cast<size_t>(worker_size - 1), shader_bytes,
                                static_cast<size_t>(shader_size - 1));
    if (code != VUMA_OK || actual != reference) {
        std::fprintf(stderr, "Hardware ABI verification failed, status=%u\n", code);
        return 8;
    }
    if (argc >= 7) {
        if (!verify_queue(dll, argv[6], shader.data(), static_cast<size_t>(shader_size - 1), mode, false))
            return 11;
        std::puts("C ABI queue verified three batches, cumulative fences, and stale handle rejection");
    }
    if (argc >= 8 && std::wstring_view(argv[7]) != L"-") {
        if (!verify_queue(dll, argv[7], shader.data(), static_cast<size_t>(shader_size - 1), mode, true))
            return 12;
        std::puts("C ABI queue recovered after a failed receipt without changing caller outputs");
    }
    if (argc >= 9) {
        if (!verify_residency(dll, argv[8], mode)) return 13;
        std::puts("C ABI residency verified four requests and unchanged data on failure");
    }
    if (argc >= 10) {
        if (!verify_shared_allocation(dll, argv[9], mode)) return 14;
        if (!verify_live_shader_residency(dll, argv[9], argv[3], mode)) return 15;
        std::puts("C ABI allocation verified 4096 bytes, budget denial and missing consumer signal");
    }
    if (argc == 11 && (!verify_native_target(dll, argv[10], mode, false) ||
                       !verify_native_target(dll, argv[10], mode, true))) return 16;
    FreeLibrary(dll);
    std::printf("abi=1 bytes_verified=%zu fallback=verified invalid_length=verified debug_required=%d\n",
                input.size(), mode == VUMA_D3D12_REQUIRE_DEBUG);
    return 0;
}
