// SPDX-License-Identifier: MPL-2.0

#include "direct_batch.hpp"
#include "budget.hpp"
#include "patch_plan.hpp"
#include <fcntl.h>
#include <io.h>
#include <string_view>
#include <sstream>

struct SharedHandle {
    HANDLE value{};
    ~SharedHandle() { if (value) CloseHandle(value); }
};

template <typename T>
static ComPtr<T> open_shared(ID3D12Device* device, const wchar_t* name) {
    SharedHandle handle;
    check(device->OpenSharedHandleByName(name, GENERIC_ALL, &handle.value), "Open named D3D12 handle");
    ComPtr<T> result;
    check(device->OpenSharedHandle(handle.value, IID_PPV_ARGS(&result)), "Open shared D3D12 object");
    return result;
}

template <class Char>
static UINT64 fence_value(std::basic_string_view<Char> value, bool allow_zero = false) {
    if (value.empty()) throw std::runtime_error("Missing owner fence value");
    UINT64 result = 0;
    for (const auto digit : value) {
        if (digit < L'0' || digit > L'9' || result > (UINT64_MAX - UINT64(digit - L'0')) / 10)
            throw std::runtime_error("Invalid owner fence value");
        result = result * 10 + UINT64(digit - L'0');
    }
    if ((!allow_zero && !result) || result == UINT64_MAX) throw std::runtime_error("Invalid owner fence value");
    return result;
}

static void record_read(ID3D12GraphicsCommandList* list, ID3D12Resource* source, ID3D12Resource* destination, UINT64 offset, UINT64 size = Payload) {
    transition(list, source, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
    list->CopyBufferRegion(destination, 0, source, offset, size);
    transition(list, source, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
}

static Bytes read_bytes(ID3D12Resource* destination) {
    const D3D12_RANGE span{0, Payload}, empty{0, 0};
    void* mapped = nullptr;
    check(destination->Map(0, &span, &mapped), "Map shared readback");
    Bytes bytes{};
    std::memcpy(bytes.data(), mapped, bytes.size());
    destination->Unmap(0, &empty);
    return bytes;
}

static void no_data(const char* protocol, const char* status) {
    if (std::printf("%s\n%s\n", protocol, status) < 0 || std::fflush(stdout) != 0)
        throw std::runtime_error("Report shared transfer status");
}

static UINT64 wait_for_fence(ID3D12Fence* fence, UINT64 expected) {
    const auto started = GetTickCount64();
    auto completed = fence->GetCompletedValue();
    while (completed < expected && GetTickCount64() - started < 250) {
        Sleep(1);
        completed = fence->GetCompletedValue();
    }
    return completed;
}

struct CopyResources {
    explicit CopyResources(ID3D12Device* device, UINT64 read_size = Payload)
        : batch(device),
          destination(buffer(device, D3D12_HEAP_TYPE_READBACK,
                             D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE, read_size)) {}
    DirectBatch batch;
    ComPtr<ID3D12Resource> destination;
    ComPtr<ID3D12Resource> upload;
};

static void transfer(const Hardware& hardware, CopyResources& copies, const wchar_t* resource_name, const wchar_t* owner_name,
                     const wchar_t* return_name, UINT64 ready, const PatchPlan& plan,
                     const Bytes& expected, const Bytes& upload_bytes, bool patch, std::optional<UINT64> window = {}, UINT64 read_size = Payload) {
    const bool write = return_name != nullptr;
    const char* protocol = patch ? "VUMA-SHARED-PATCH/1" : (write ? "VUMA-SHARED-WRITE/1" : "VUMA-SHARED-READ/1");
    const auto& device = hardware.device;
    const auto fence = open_shared<ID3D12Fence>(device.Get(), owner_name);
    const auto completed = wait_for_fence(fence.Get(), ready);
    if (completed < ready) {
        no_data(protocol, "not-ready");
        return;
    }
    if (completed == UINT64_MAX) throw std::runtime_error("Invalid owner fence completion");
    ComPtr<ID3D12Fence> returned;
    if (write) {
        if (completed != ready || std::wstring_view(owner_name) == return_name)
            throw std::runtime_error("Invalid shared write handoff");
        returned = open_shared<ID3D12Fence>(device.Get(), return_name);
        if (returned->GetCompletedValue() >= ready)
            throw std::runtime_error("Return fence already reached this handoff");
    }
    const auto source = open_shared<ID3D12Resource>(device.Get(), resource_name);
    const auto desc = source->GetDesc();
    const auto base = window.value_or(0);
    if (desc.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER || desc.Width < read_size ||
        base > desc.Width - read_size || (!window && desc.Width != Payload))
        throw std::runtime_error("Unsupported shared resource shape or window");

    auto& batch = copies.batch;
    const auto& destination = copies.destination;
    if (batch.last_fence()) batch.reopen();
    record_read(batch.commands(), source.Get(), destination.Get(), base, read_size);
    batch.finish();
    if (!write && read_size != Payload) {
        const D3D12_RANGE span{0, read_size}, empty{0, 0};
        void* mapped = nullptr;
        if (hardware.debug_layer) validate_debug_messages(device.Get());
        check(destination->Map(0, &span, &mapped), "Map shared range");
        const auto count = static_cast<size_t>(read_size);
        const bool sent = std::printf("%s\n%u %llu %llu\n", protocol, unsigned(hardware.debug_layer),
                                      completed, batch.last_fence()) >= 0 &&
                          std::fwrite(mapped, 1, count, stdout) == count && std::fflush(stdout) == 0;
        destination->Unmap(0, &empty);
        if (!sent) throw std::runtime_error("Report shared range");
        return;
    }
    auto bytes = read_bytes(destination.Get());
    if (hardware.debug_layer) validate_debug_messages(device.Get());
    if (write && bytes != expected) {
        no_data(protocol, "mismatch");
        return;
    }
    if (write) {
        auto& upload = copies.upload;
        if (!upload) upload = buffer(device.Get(), D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                                     D3D12_RESOURCE_FLAG_NONE);
        const D3D12_RANGE span{0, plan.bytes}, empty{0, 0};
        void* ptr = nullptr;
        check(upload->Map(0, &empty, &ptr), "Map shared replacement");
        std::memcpy(ptr, upload_bytes.data(), plan.bytes);
        upload->Unmap(0, &span);

        batch.reopen();
        auto* list = batch.commands();
        transition(list, source.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        auto replacement = bytes;
        UINT offset = 0;
        for (const auto& range : plan.runs) {
            list->CopyBufferRegion(source.Get(), base + range.start, upload.Get(), offset, range.length);
            std::memcpy(replacement.data() + range.start, upload_bytes.data() + offset, range.length);
            offset += range.length;
        }
        transition(list, source.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON);
        record_read(list, source.Get(), destination.Get(), base);
        batch.finish();
        bytes = read_bytes(destination.Get());
        if (bytes != replacement) throw std::runtime_error("Shared update failed readback verification");
        if (hardware.debug_layer) validate_debug_messages(device.Get());
        check(returned->Signal(ready), "Publish verified return fence");
    }
    if (std::printf("%s\n%u %llu %llu", protocol, unsigned(hardware.debug_layer),
                    completed, batch.last_fence()) < 0 ||
        (write && std::printf(" %llu", ready) < 0) ||
        (patch && std::printf(" %u %zu", plan.bytes, plan.runs.size()) < 0) || std::putchar('\n') == EOF ||
        std::fwrite(bytes.data(), 1, bytes.size(), stdout) != bytes.size() || std::fflush(stdout) != 0)
        throw std::runtime_error("Report shared readback");
}

static void session(const Hardware& hardware, const wchar_t* resource_name, const wchar_t* owner_name,
                    const wchar_t* return_name, bool windows) {
    CopyResources copies(hardware.device.Get());
    if (std::printf("VUMA-SHARED-SESSION/%u\n", windows ? 3u : 2u) < 0 || std::fflush(stdout) != 0)
        throw std::runtime_error("Report shared session start");
    for (unsigned count = 0; count < 32; ++count) {
        char line[128];
        if (!std::fgets(line, sizeof(line), stdin)) {
            if (std::ferror(stdin)) throw std::runtime_error("Read shared session request");
            return;
        }
        const std::string_view header(line);
        if (header.empty() || header.back() != '\n')
            throw std::runtime_error("Invalid shared session request");
        std::istringstream fields{std::string(header)};
        std::string token;
        if (!(fields >> token)) throw std::runtime_error("Missing shared session fence");
        const auto ready = fence_value(std::string_view(token));
        PatchPlan plan;
        std::optional<UINT64> window;
        if (fields >> token) {
            if (windows && !token.empty() && token.front() == '@')
                window = fence_value(std::string_view(token).substr(1), true);
            else
                plan.add(std::string_view(token));
        }
        while (fields >> token) plan.add(std::string_view(token));
        Bytes expected{}, patch{};
        if (plan.runs.empty() ||
            std::fread(expected.data(), 1, expected.size(), stdin) != expected.size() ||
            std::fread(patch.data(), 1, plan.bytes, stdin) != plan.bytes || std::ferror(stdin))
            throw std::runtime_error("Incomplete shared session request");
        transfer(hardware, copies, resource_name, owner_name, return_name, ready, plan, expected, patch, true, window);
    }
    if (std::fgetc(stdin) != EOF || std::ferror(stdin))
        throw std::runtime_error("Shared session request limit exceeded");
}

static void allocate_shared(const Hardware& hardware, const wchar_t* resource_name,
                            const wchar_t* fence_name, UINT64 cap, const wchar_t* consumer_name, UINT64 size, bool unordered_access = false, std::optional<UINT64> cycles = {}, bool capture_writes = false) {
    if (size < Payload || size > 1024 * 1024) throw std::runtime_error("Invalid shared allocation length");
    std::vector<unsigned char> expected(static_cast<size_t>(size));
    if (std::fread(expected.data(), 1, expected.size(), stdin) != expected.size() || std::ferror(stdin))
        throw std::runtime_error("Incomplete shared allocation input");
    const auto& device = hardware.device;
    ComPtr<IDXGIAdapter3> adapter;
    check(hardware.dxgi.As(&adapter), "Query allocation adapter");
    const auto desc = buffer_desc(size, unordered_access ? D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS : D3D12_RESOURCE_FLAG_NONE);
    const auto info = device->GetResourceAllocationInfo(0, 1, &desc);
    const auto budget = query(adapter.Get());
    if (!info.SizeInBytes || info.SizeInBytes == UINT64_MAX)
        throw std::runtime_error("Invalid shared allocation size");
    if (info.SizeInBytes > cap || !local_has_space(budget, info.SizeInBytes)) {
        no_data("VUMA-SHARED-ALLOCATE/1", "denied");
        return;
    }
    D3D12_HEAP_PROPERTIES heap{};
    heap.Type = D3D12_HEAP_TYPE_DEFAULT;
    heap.CreationNodeMask = heap.VisibleNodeMask = 1;
    ComPtr<ID3D12Resource> resource;
    check(device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_SHARED, &desc, D3D12_RESOURCE_STATE_COMMON,
                                          nullptr, IID_PPV_ARGS(&resource)), "Create VUMA-owned shared buffer");
    auto upload = buffer(device.Get(), D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                               D3D12_RESOURCE_FLAG_NONE, size);
    const auto readback = buffer(device.Get(), D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                                 D3D12_RESOURCE_FLAG_NONE, size);
    DirectBatch batch(device.Get());
    const D3D12_RANGE empty{0, 0}, span{0, size};
    void* ptr = nullptr;
    check(upload->Map(0, &empty, &ptr), "Map shared allocation seed");
    std::memcpy(ptr, expected.data(), expected.size());
    upload->Unmap(0, &span);
    auto* list = batch.commands();
    transition(list, resource.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
    list->CopyBufferRegion(resource.Get(), 0, upload.Get(), 0, size);
    transition(list, resource.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE);
    list->CopyBufferRegion(readback.Get(), 0, resource.Get(), 0, size);
    transition(list, resource.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
    batch.finish();
    upload.Reset();
    check(readback->Map(0, &span, &ptr), "Map shared allocation verification");
    const bool seeded = std::memcmp(ptr, expected.data(), expected.size()) == 0;
    readback->Unmap(0, &empty);
    if (!seeded)
        throw std::runtime_error("Shared allocation seed verification failed");
    if (hardware.debug_layer) validate_debug_messages(device.Get());
    ComPtr<ID3D12Fence> fence;
    check(device->CreateFence(0, D3D12_FENCE_FLAG_SHARED, IID_PPV_ARGS(&fence)), "Create allocation fence");
    check(fence->Signal(1), "Publish shared allocation fence");
    SharedHandle shared_resource, shared_fence, shared_consumer;
    ComPtr<ID3D12Fence> consumer;
    if (consumer_name) {
        check(device->CreateFence(0, D3D12_FENCE_FLAG_SHARED, IID_PPV_ARGS(&consumer)), "Create consumer fence");
        check(device->CreateSharedHandle(consumer.Get(), nullptr, GENERIC_ALL, consumer_name, &shared_consumer.value),
              "Publish VUMA-owned consumer fence");
    }
    check(device->CreateSharedHandle(resource.Get(), nullptr, GENERIC_ALL, resource_name, &shared_resource.value),
          "Publish VUMA-owned resource");
    check(device->CreateSharedHandle(fence.Get(), nullptr, GENERIC_ALL, fence_name, &shared_fence.value),
          "Publish VUMA-owned fence");
    if (std::printf("VUMA-SHARED-ALLOCATE/1\nlocal %llu %llu %llu %u 1\n", info.SizeInBytes,
                    budget.local.Budget, budget.local.CurrentUsage, unsigned(hardware.debug_layer)) < 0 ||
        std::fflush(stdout) != 0) throw std::runtime_error("Report shared allocation");
    UINT64 retire_at = 1;
    for (UINT64 round = 0; cycles && (*cycles == 0 || round < *cycles); ++round) {
        if (retire_at == UINT64_MAX - 1) throw std::runtime_error("Shared handoff fence exhausted");
        const auto evict = std::fgetc(stdin);
        if (evict == EOF && !std::ferror(stdin)) break;
        if (consumer->GetCompletedValue() != retire_at)
            throw std::runtime_error("Shared eviction or reuse requires a completed consumer fence");
        if (evict == 'H') {
            ++retire_at;
            check(fence->Signal(retire_at), "Publish resident allocation fence");
            if (std::printf("reused %llu\n", retire_at) < 0 || std::fflush(stdout) != 0)
                throw std::runtime_error("Report resident allocation reuse");
            continue;
        }
        if (evict != 'E') throw std::runtime_error("Invalid shared residence command");
        if (capture_writes) {
            batch.reopen();
            record_read(batch.commands(), resource.Get(), readback.Get(), 0, size);
            batch.finish();
            check(readback->Map(0, &span, &ptr), "Map completed shared writes before eviction");
            std::memcpy(expected.data(), ptr, expected.size());
            readback->Unmap(0, &empty);
        }
        ID3D12Pageable* pages[]{resource.Get()};
        check(device->Evict(1, pages), "Evict VUMA-owned shared buffer");
        const auto evicted = query(adapter.Get());
        if (std::printf("evicted %llu\n", evicted.local.CurrentUsage) < 0 || std::fflush(stdout) != 0)
            throw std::runtime_error("Report shared eviction");
        const auto restore = std::fgetc(stdin);
        if (restore == EOF && !std::ferror(stdin)) return;
        if (restore == 'X') {
            if (std::fgetc(stdin) != EOF || std::ferror(stdin))
                throw std::runtime_error("Unexpected input after evicted retirement");
            if (std::puts("retired-evicted") == EOF || std::fflush(stdout) != 0)
                throw std::runtime_error("Report evicted retirement");
            return;
        }
        if (restore != 'R' || !local_has_space(query(adapter.Get()), info.SizeInBytes))
            throw std::runtime_error("Shared restoration could not be admitted");
        check(device->MakeResident(1, pages), "Restore VUMA-owned shared buffer");
        batch.reopen();
        record_read(batch.commands(), resource.Get(), readback.Get(), 0, size);
        batch.finish();
        check(readback->Map(0, &span, &ptr), "Map restored allocation");
        const bool restored = std::memcmp(ptr, expected.data(), expected.size()) == 0;
        readback->Unmap(0, &empty);
        if (!restored) throw std::runtime_error("Restored shared allocation does not match");
        if (hardware.debug_layer) validate_debug_messages(device.Get());
        ++retire_at;
        check(fence->Signal(retire_at), "Publish restored allocation fence");
        if (std::printf("restored %llu %llu\n", retire_at, size) < 0 || std::fflush(stdout) != 0)
            throw std::runtime_error("Report restored allocation");
    }
    if (std::fgetc(stdin) != EOF || std::ferror(stdin))
        throw std::runtime_error("Unexpected shared allocation release input");
    if (consumer) {
        const auto value = consumer->GetCompletedValue();
        const int report = value == retire_at ? std::printf("retired %llu\n", retire_at) : std::puts("consumer-incomplete");
        if (report < 0 || std::fflush(stdout) != 0)
            throw std::runtime_error("Report shared retirement");
    }
}

static bool supports_mixed_heap(ID3D12Device* device) {
    D3D12_FEATURE_DATA_D3D12_OPTIONS options{};
    check(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, &options, sizeof(options)),
          "Query resource heap tier");
    return options.ResourceHeapTier == D3D12_RESOURCE_HEAP_TIER_2;
}

static void allocate_shared_heap(const Hardware& hardware, UINT64 bytes, UINT64 cap,
                                 const wchar_t* name, const wchar_t* done_name,
                                 D3D12_HEAP_FLAGS restrictions, UINT64 final_fence) {
    if (!bytes || bytes % D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT)
        throw std::runtime_error("Invalid shared heap size");
    const auto& device = hardware.device;
    if (restrictions == D3D12_HEAP_FLAG_NONE && !supports_mixed_heap(device.Get())) {
        no_data("VUMA-SHARED-HEAP/1", "unsupported");
        return;
    }
    ComPtr<IDXGIAdapter3> adapter;
    check(hardware.dxgi.As(&adapter), "Query shared heap adapter");
    if (bytes > cap || !local_has_space(query(adapter.Get()), bytes)) {
        no_data("VUMA-SHARED-HEAP/1", "denied");
        return;
    }
    D3D12_HEAP_DESC desc{};
    desc.SizeInBytes = bytes;
    desc.Properties.Type = D3D12_HEAP_TYPE_DEFAULT;
    desc.Properties.CreationNodeMask = desc.Properties.VisibleNodeMask = 1;
    desc.Flags = restrictions | D3D12_HEAP_FLAG_SHARED;
    ComPtr<ID3D12Heap> heap;
    ComPtr<ID3D12Fence> done;
    SharedHandle heap_handle, done_handle;
    const auto created = device->CreateHeap(&desc, IID_PPV_ARGS(&heap));
    if (created == E_OUTOFMEMORY) {
        no_data("VUMA-SHARED-HEAP/1", "denied");
        return;
    }
    check(created, "Create VUMA shared heap");
    check(device->CreateFence(0, D3D12_FENCE_FLAG_SHARED, IID_PPV_ARGS(&done)), "Create heap consumer fence");
    check(device->CreateSharedHandle(done.Get(), nullptr, GENERIC_ALL, done_name, &done_handle.value),
          "Publish heap consumer fence");
    check(device->CreateSharedHandle(heap.Get(), nullptr, GENERIC_ALL, name, &heap_handle.value),
          "Publish VUMA shared heap");
    if (hardware.debug_layer) validate_debug_messages(device.Get());
    if (std::printf("VUMA-SHARED-HEAP/1\n%llu %u\n", bytes, unsigned(hardware.debug_layer)) < 0 ||
        std::fflush(stdout) != 0) throw std::runtime_error("Report VUMA shared heap");
    for (int input; (input = std::fgetc(stdin)) != EOF;) {
        if (input == 'F' && final_fence != 1) {
            const auto value = done->GetCompletedValue();
            if (value > final_fence || FAILED(device->GetDeviceRemovedReason())) {
                if (std::puts("invalid-fence") == EOF) throw std::runtime_error("Report invalid arena fence");
            } else if (std::printf("%llu\n", value) < 0) {
                throw std::runtime_error("Report arena fence");
            }
            if (std::fflush(stdout) != 0) throw std::runtime_error("Flush arena fence reply");
            continue;
        }
        if (input == 'B' && restrictions == D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS) {
            char text[24]{};
            if (!std::fgets(text, sizeof(text), stdin))
                throw std::runtime_error("Missing placed buffer width");
            auto width_text = std::string_view(text);
            if (width_text.empty() || width_text.back() != '\n')
                throw std::runtime_error("Invalid placed buffer width line");
            width_text.remove_suffix(1);
            const auto width = fence_value(width_text);
            if (width > 64 * 1024 * 1024) throw std::runtime_error("Invalid placed buffer width");
            const auto resource = buffer_desc(width, D3D12_RESOURCE_FLAG_NONE);
            const auto info = device->GetResourceAllocationInfo(0, 1, &resource);
            if (!info.SizeInBytes || info.SizeInBytes == UINT64_MAX ||
                std::printf("%llu %llu\n", info.SizeInBytes, info.Alignment) < 0 ||
                std::fflush(stdout) != 0) throw std::runtime_error("Report live buffer placement");
            continue;
        }
        if (input != 'P') throw std::runtime_error("Unexpected shared heap input");
        const auto value = done->GetCompletedValue();
        const char* reply = value > final_fence || FAILED(device->GetDeviceRemovedReason())
            ? "invalid-fence" : value == final_fence ? "ready" : "pending";
        if (std::puts(reply) == EOF || std::fflush(stdout) != 0)
            throw std::runtime_error("Report heap retirement status");
    }
    if (std::ferror(stdin))
        throw std::runtime_error("Unexpected shared heap input");
    // A runtime can queue its final signal immediately before requesting close.
    // Keep ownership during the wait and accept only the exact retirement value.
    const auto completed = restrictions == D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS
        ? done->GetCompletedValue() : wait_for_fence(done.Get(), final_fence);
    if (std::puts(completed == final_fence ? "retired 1" : "consumer-incomplete") == EOF ||
        std::fflush(stdout) != 0) throw std::runtime_error("Report shared heap retirement");
}

static D3D12_RESOURCE_DESC rgba8_placement_desc(UINT64 width, UINT64 height) {
    if (width > D3D12_REQ_TEXTURE2D_U_OR_V_DIMENSION || height > D3D12_REQ_TEXTURE2D_U_OR_V_DIMENSION)
        throw std::runtime_error("Invalid placed texture dimensions");
    D3D12_RESOURCE_DESC desc{};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    desc.Width = width;
    desc.Height = static_cast<UINT>(height);
    desc.DepthOrArraySize = desc.MipLevels = 1;
    desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    desc.SampleDesc.Count = 1;
    return desc;
}

static void report_mixed_placement(const std::vector<D3D12_RESOURCE_DESC>& descriptions, bool needs_tier2) {
    if (_setmode(_fileno(stdout), _O_BINARY) < 0)
        throw std::runtime_error("Set mixed placement output binary");
    const auto hardware = select_hardware();
    if (needs_tier2 && !supports_mixed_heap(hardware.device.Get())) {
        if (std::puts("unsupported") == EOF || std::fflush(stdout) != 0)
            throw std::runtime_error("Report unsupported mixed heap");
        return;
    }
    for (const auto& desc : descriptions) {
        const auto info = hardware.device->GetResourceAllocationInfo(0, 1, &desc);
        if (!info.SizeInBytes || info.SizeInBytes == UINT64_MAX ||
            std::printf("%llu %llu\n", info.SizeInBytes, info.Alignment) < 0)
            throw std::runtime_error("Report mixed placement info");
    }
    if (std::fflush(stdout) != 0) throw std::runtime_error("Flush mixed placement info");
}

int wmain(int argc, wchar_t** argv) {
    try {
        if (argc == 4 && std::wstring_view(argv[1]) == L"--rgba8-placement-info") {
            report_mixed_placement({rgba8_placement_desc(fence_value(std::wstring_view(argv[2])),
                                                        fence_value(std::wstring_view(argv[3])))}, true);
            return 0;
        }
        if (argc >= 4 && std::wstring_view(argv[1]) == L"--mixed-placement-info") {
            const auto buffers = fence_value(std::wstring_view(argv[2]), true);
            const auto textures = fence_value(std::wstring_view(argv[3]), true);
            if ((!buffers && !textures) || buffers > 64 || textures > 64 ||
                static_cast<UINT64>(argc) != 4 + buffers + 2 * textures)
                throw std::runtime_error("Invalid mixed placement count");
            std::vector<D3D12_RESOURCE_DESC> descriptions;
            descriptions.reserve(static_cast<size_t>(buffers + textures));
            int arg = 4;
            for (UINT64 i = 0; i < buffers; ++i) {
                const auto width = fence_value(std::wstring_view(argv[arg++]));
                if (width > 64 * 1024 * 1024)
                    throw std::runtime_error("Invalid placed buffer width");
                descriptions.push_back(buffer_desc(width, D3D12_RESOURCE_FLAG_NONE));
            }
            for (UINT64 i = 0; i < textures; ++i) {
                const auto width = fence_value(std::wstring_view(argv[arg++]));
                const auto height = fence_value(std::wstring_view(argv[arg++]));
                descriptions.push_back(rgba8_placement_desc(width, height));
            }
            report_mixed_placement(descriptions, buffers != 0 && textures != 0);
            return 0;
        }
        std::optional<D3D12_HEAP_FLAGS> restrictions;
        UINT64 final_fence = 1;
        if (argc == 6) {
            const auto command = std::wstring_view(argv[1]);
            if (command == L"--allocate-heap") restrictions = D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS;
            if (command == L"--allocate-texture-heap") restrictions = D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES;
            if (command == L"--allocate-mixed-heap") restrictions = D3D12_HEAP_FLAG_NONE;
            if (command == L"--allocate-buffer-arena") {
                restrictions = D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS;
                final_fence = UINT64_MAX - 1;
            }
        }
        if (restrictions) {
            if (_setmode(_fileno(stdout), _O_BINARY) < 0)
                throw std::runtime_error("Set shared heap output binary");
            allocate_shared_heap(select_hardware(), fence_value(std::wstring_view(argv[2])),
                                 fence_value(std::wstring_view(argv[3]), true),
                                 argv[4], argv[5], *restrictions, final_fence);
            return 0;
        }
        const bool uav_size = argc == 3 && std::wstring_view(argv[1]) == L"--allocation-size-uav";
        const bool placement = argc == 3 && std::wstring_view(argv[1]) == L"--placement-info";
        if (placement || uav_size || (argc == 3 && std::wstring_view(argv[1]) == L"--allocation-size")) {
            if (_setmode(_fileno(stdout), _O_BINARY) < 0)
                throw std::runtime_error("Set allocation size output binary");
            const auto size = fence_value(std::wstring_view(argv[2]));
            const UINT64 max_size = (placement ? 64 : 1) * 1024 * 1024;
            if ((!placement && size < Payload) || size > max_size)
                throw std::runtime_error("Invalid shared allocation length");
            const auto hardware = select_hardware();
            const auto desc = buffer_desc(size, uav_size ? D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS : D3D12_RESOURCE_FLAG_NONE);
            const auto info = hardware.device->GetResourceAllocationInfo(0, 1, &desc);
            if (!info.SizeInBytes || info.SizeInBytes == UINT64_MAX)
                throw std::runtime_error("Invalid shared allocation size");
            const auto written = placement
                ? std::printf("%llu %llu\n", info.SizeInBytes, info.Alignment)
                : std::printf("%llu\n", info.SizeInBytes);
            if (written < 0 || std::fflush(stdout) != 0)
                throw std::runtime_error("Report shared allocation size");
            return 0;
        }
        if ((argc == 5 || argc == 6) && std::wstring_view(argv[1]) == L"--allocate") {
            if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0)
                throw std::runtime_error("Set allocation streams binary");
            allocate_shared(select_hardware(), argv[2], argv[3], fence_value(std::wstring_view(argv[4]), true),
                            argc == 6 ? argv[5] : nullptr, Payload);
            return 0;
        }
        const bool uav_allocation = argc == 7 && std::wstring_view(argv[1]) == L"--allocate-uav";
        const bool uav_cycle = argc == 8 && std::wstring_view(argv[1]) == L"--allocate-cycle-uav";
        const bool capture_writes = uav_cycle || (argc == 8 && std::wstring_view(argv[1]) == L"--allocate-cycle-writable");
        const bool cycle = capture_writes || (argc == 8 && std::wstring_view(argv[1]) == L"--allocate-cycle");
        if (cycle || uav_allocation || (argc == 7 && std::wstring_view(argv[1]) == L"--allocate-sized")) {
            if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0)
                throw std::runtime_error("Set sized allocation streams binary");
            const auto cycles = cycle ? std::optional<UINT64>(fence_value(std::wstring_view(argv[7]), true)) : std::nullopt;
            if (cycles && *cycles > 32) throw std::runtime_error("Invalid migration cycle count");
            allocate_shared(select_hardware(), argv[2], argv[3], fence_value(std::wstring_view(argv[4]), true),
                            argv[6], fence_value(std::wstring_view(argv[5])), uav_allocation || uav_cycle, cycles, capture_writes);
            return 0;
        }
        const bool windows = argc == 5 && std::wstring_view(argv[1]) == L"--window-session";
        if (windows || (argc == 5 && std::wstring_view(argv[1]) == L"--patch-session")) {
            if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0)
                throw std::runtime_error("Set shared session streams binary");
            const auto hardware = select_hardware();
            session(hardware, argv[2], argv[3], argv[4], windows);
            return 0;
        }
        std::optional<UINT64> window;
        UINT64 read_size = Payload;
        if (argc == 7 && std::wstring_view(argv[1]) == L"--read-span") {
            window = fence_value(std::wstring_view(argv[2]), true);
            read_size = fence_value(std::wstring_view(argv[3]));
            if (read_size > 1024 * 1024) throw std::runtime_error("Invalid shared read length");
            argc -= 3;
            argv += 3;
        } else if (argc >= 3 && std::wstring_view(argv[1]) == L"--window") {
            window = fence_value(std::wstring_view(argv[2]), true);
            argc -= 2;
            argv += 2;
        }
        if (argc < 4 || argc > 5 + int(MaxRuns))
            throw std::runtime_error("Expected resource, owner fence, value, optional return fence and byte ranges");
        const bool write = argc >= 5;
        const bool patch = argc > 5;
        const auto ready = fence_value(std::wstring_view(argv[3]));
        PatchPlan plan;
        if (patch) {
            for (int i = 5; i < argc; ++i) plan.add(std::wstring_view(argv[i]));
        } else if (write) {
            plan.runs.push_back({0, Payload});
            plan.bytes = Payload;
        }
        Bytes expected{}, upload_bytes{};
        if (write && (_setmode(_fileno(stdin), _O_BINARY) < 0 ||
            std::fread(expected.data(), 1, expected.size(), stdin) != expected.size() ||
            std::fread(upload_bytes.data(), 1, plan.bytes, stdin) != plan.bytes ||
            std::fgetc(stdin) != EOF || std::ferror(stdin)))
            throw std::runtime_error("Invalid shared update payload");
        if (_setmode(_fileno(stdout), _O_BINARY) < 0) throw std::runtime_error("Set stdout binary");
        const auto hardware = select_hardware();
        CopyResources copies(hardware.device.Get(), read_size);
        transfer(hardware, copies, argv[1], argv[2], write ? argv[4] : nullptr, ready, plan, expected, upload_bytes, patch, window, read_size);
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
