// SPDX-License-Identifier: MPL-2.0

#include "direct_batch.hpp"
#include "budget.hpp"
#include <fcntl.h>
#include <io.h>
#include <string_view>

static UINT dimension(std::wstring_view text) {
    if (text.empty() || text.size() > 3) throw std::runtime_error("Invalid texture dimension");
    UINT value = 0;
    for (const auto digit : text) {
        if (digit < L'0' || digit > L'9') throw std::runtime_error("Invalid texture dimension");
        value = value * 10 + UINT(digit - L'0');
    }
    if (value > 256) throw std::runtime_error("Texture dimension exceeds test capacity");
    return value;
}

struct Mip {
    UINT width;
    UINT height;
    UINT rows;
    UINT row_bytes;
    size_t packed_offset;
    size_t packed_size;
};

static std::vector<Mip> shape(UINT width, UINT height, UINT levels, bool bc1) {
    if (!width || !height || !levels || levels > 9) throw std::runtime_error("Invalid mip chain");
    std::vector<Mip> mips;
    size_t offset = 0;
    for (UINT level = 0; level < levels; ++level) {
        const UINT rows = bc1 ? (height + 3) / 4 : height;
        const UINT row_bytes = bc1 ? ((width + 3) / 4) * 8 : width * 4;
        const auto bytes = size_t{rows} * row_bytes;
        mips.push_back({width, height, rows, row_bytes, offset, bytes});
        offset += bytes;
        if (width == 1 && height == 1 && level + 1 < levels)
            throw std::runtime_error("Too many mip levels");
        width = (width > 1) ? width / 2 : 1;
        height = (height > 1) ? height / 2 : 1;
    }
    return mips;
}

static void run(const std::vector<Mip>& mips, UINT selected, const D3D12_BOX* region,
                const std::vector<unsigned char>& input, bool bc1) {
    const auto hardware = select_hardware();
    const auto& device = hardware.device;
    const auto levels = static_cast<UINT>(mips.size());
    const auto chain_bytes = mips.back().packed_offset + mips.back().packed_size;
    D3D12_RESOURCE_DESC desc{};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    desc.Width = mips.front().width;
    desc.Height = mips.front().height;
    desc.DepthOrArraySize = 1;
    desc.MipLevels = static_cast<UINT16>(levels);
    desc.Format = bc1 ? DXGI_FORMAT_BC1_UNORM : DXGI_FORMAT_R8G8B8A8_UNORM;
    desc.SampleDesc.Count = 1;

    std::vector<D3D12_PLACED_SUBRESOURCE_FOOTPRINT> footprints(levels);
    std::vector<UINT> rows(levels);
    std::vector<UINT64> row_bytes(levels);
    UINT64 total = 0;
    device->GetCopyableFootprints(&desc, 0, levels, 0, footprints.data(), rows.data(),
                                  row_bytes.data(), &total);
    if (!total || total == UINT64_MAX) throw std::runtime_error("Invalid texture copy footprint size");
    for (UINT level = 0; level < levels; ++level) {
        const auto& placed = footprints[level];
        const auto& mip = mips[level];
        if (rows[level] != mip.rows || row_bytes[level] != mip.row_bytes ||
            placed.Footprint.RowPitch < row_bytes[level] || placed.Footprint.Depth != 1 ||
            placed.Offset > total ||
            UINT64{mip.rows - 1} * placed.Footprint.RowPitch + row_bytes[level] > total - placed.Offset)
            throw std::runtime_error("Unexpected texture copy footprint");
    }

    D3D12_HEAP_PROPERTIES heap{};
    heap.Type = D3D12_HEAP_TYPE_DEFAULT;
    heap.CreationNodeMask = heap.VisibleNodeMask = 1;
    ComPtr<ID3D12Resource> texture;
    check(device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST,
                                           nullptr, IID_PPV_ARGS(&texture)), "Create committed texture");

    std::array<ComPtr<ID3D12Resource>, 2> upload, readback;
    const D3D12_RANGE empty{0, 0}, span{0, total};
    for (unsigned pass = 0; pass < upload.size(); ++pass) {
        upload[pass] = buffer(device.Get(), D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                              D3D12_RESOURCE_FLAG_NONE, total);
        readback[pass] = buffer(device.Get(), D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                                D3D12_RESOURCE_FLAG_NONE, total);
        void* mapped = nullptr;
        check(upload[pass]->Map(0, &empty, &mapped), "Map texture upload");
        auto* destination = static_cast<unsigned char*>(mapped);
        for (UINT level = 0; level < levels; ++level) {
            if (pass != 0 && level != selected) continue;
            const auto& mip = mips[level];
            const auto& placed = footprints[level];
            const auto packed_offset = pass == 0 ? mip.packed_offset : chain_bytes;
            for (UINT row = 0; row < mip.rows; ++row)
                std::memcpy(destination + placed.Offset + size_t{row} * placed.Footprint.RowPitch,
                            input.data() + packed_offset + size_t{row} * row_bytes[level], row_bytes[level]);
        }
        upload[pass]->Unmap(0, &span);
    }

    D3D12_COMMAND_QUEUE_DESC queue_desc{};
    queue_desc.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> list;
    ComPtr<ID3D12Fence> fence;
    check(device->CreateCommandQueue(&queue_desc, IID_PPV_ARGS(&queue)), "Create texture queue");
    check(device->CreateCommandAllocator(queue_desc.Type, IID_PPV_ARGS(&allocator)), "Create allocator");
    check(device->CreateCommandList(0, queue_desc.Type, allocator.Get(), nullptr,
                                   IID_PPV_ARGS(&list)), "Create texture list");
    check(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "Create fence");
    Handle event;
    if (!event.value) throw std::runtime_error("CreateEvent failed");

    D3D12_TEXTURE_COPY_LOCATION native{};
    native.pResource = texture.Get();
    native.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
    D3D12_TEXTURE_COPY_LOCATION linear{};
    linear.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
    for (unsigned pass = 0; pass < upload.size(); ++pass) {
        if (pass != 0)
            transition(list.Get(), texture.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST);
        linear.pResource = upload[pass].Get();
        for (UINT level = 0; level < levels; ++level) {
            if (pass != 0 && level != selected) continue;
            native.SubresourceIndex = level;
            linear.PlacedFootprint = footprints[level];
            const auto* patch = pass == 0 ? nullptr : region;
            list->CopyTextureRegion(&native, patch ? patch->left : 0, patch ? patch->top : 0, 0, &linear, patch);
        }
        transition(list.Get(), texture.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE);
        linear.pResource = readback[pass].Get();
        for (UINT level = 0; level < levels; ++level) {
            native.SubresourceIndex = level;
            linear.PlacedFootprint = footprints[level];
            list->CopyTextureRegion(&linear, 0, 0, 0, &native, nullptr);
        }
    }
    check(list->Close(), "Close texture list");
    check(fence->SetEventOnCompletion(1, event.value), "Register texture fence");
    ID3D12CommandList* submission[]{list.Get()};
    queue->ExecuteCommandLists(1, submission);
    if (FAILED(queue->Signal(fence.Get(), 1)) || WaitForSingleObject(event.value, 15000) != WAIT_OBJECT_0 ||
        fence->GetCompletedValue() != 1 || FAILED(device->GetDeviceRemovedReason()))
        abort_submission("Texture copy fence failed");

    std::vector<unsigned char> packed(2 * chain_bytes);
    for (unsigned pass = 0; pass < readback.size(); ++pass) {
        void* mapped = nullptr;
        check(readback[pass]->Map(0, &span, &mapped), "Map texture readback");
        const auto* source = static_cast<const unsigned char*>(mapped);
        for (UINT level = 0; level < levels; ++level) {
            const auto& mip = mips[level];
            const auto& placed = footprints[level];
            for (UINT row = 0; row < mip.rows; ++row)
                std::memcpy(packed.data() + pass * chain_bytes + mip.packed_offset + size_t{row} * row_bytes[level],
                            source + placed.Offset + size_t{row} * placed.Footprint.RowPitch, row_bytes[level]);
        }
        readback[pass]->Unmap(0, &empty);
    }
    if (hardware.debug_layer) validate_debug_messages(device.Get());
    if (region) {
        std::printf("%s\n%u %u 1\n", bc1 ? "VUMA-TEXTURE-BC1/1" : "VUMA-TEXTURE/1",
                    unsigned(hardware.debug_layer), footprints[0].Footprint.RowPitch);
    } else {
        std::printf("%s\n%u %u %u 1\n", bc1 ? "VUMA-TEXTURE-BC1-MIPS/1" : "VUMA-TEXTURE-MIPS/1",
                    unsigned(hardware.debug_layer), levels, selected);
        for (UINT level = 0; level < levels; ++level) {
            const auto& placed = footprints[level];
            std::printf("%u %u %u %llu\n", mips[level].width, mips[level].height,
                        placed.Footprint.RowPitch, placed.Offset);
        }
    }
    if (std::fwrite(packed.data(), 1, packed.size(), stdout) != packed.size() || std::fflush(stdout) != 0)
        throw std::runtime_error("Cannot report texture copy");
}

struct TextureHandle {
    HANDLE value{};
    ~TextureHandle() { if (value) CloseHandle(value); }
};

template <typename T>
static ComPtr<T> open_texture_object(ID3D12Device* device, const wchar_t* name) {
    TextureHandle handle;
    check(device->OpenSharedHandleByName(name, GENERIC_ALL, &handle.value), "Open shared texture handle");
    ComPtr<T> object;
    check(device->OpenSharedHandle(handle.value, IID_PPV_ARGS(&object)), "Import shared texture object");
    return object;
}

static UINT64 texture_cap(std::wstring_view text) {
    if (text.empty()) throw std::runtime_error("Missing texture allocation cap");
    UINT64 result = 0;
    for (const auto digit : text) {
        if (digit < L'0' || digit > L'9' || result > (UINT64_MAX - UINT64(digit - L'0')) / 10)
            throw std::runtime_error("Invalid texture allocation cap");
        result = result * 10 + UINT64(digit - L'0');
    }
    return result;
}

enum class TextureLease { Shared, ImmutableCycle, CopyCycle, RenderCycle, FloatRenderCycle };
enum class TextureWrite { None, Inspect, Copy, Clear };

static D3D12_RESOURCE_DESC shared_texture_desc(UINT width, UINT height, TextureLease lease) {
    if (!width || !height) throw std::runtime_error("Empty shared texture");
    D3D12_RESOURCE_DESC desc{};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    desc.Width = width;
    desc.Height = height;
    desc.DepthOrArraySize = desc.MipLevels = 1;
    desc.Format = lease == TextureLease::FloatRenderCycle ? DXGI_FORMAT_R32G32B32A32_FLOAT : DXGI_FORMAT_R8G8B8A8_UNORM;
    if (lease == TextureLease::RenderCycle || lease == TextureLease::FloatRenderCycle) desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
    desc.SampleDesc.Count = 1;
    return desc;
}

struct SharedTextureCopy {
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT placed{};
    UINT64 size{};
    UINT height;
    size_t row_bytes;

    SharedTextureCopy(ID3D12Device* device, const D3D12_RESOURCE_DESC& desc)
        : height(desc.Height), row_bytes(static_cast<size_t>(desc.Width) * (desc.Format == DXGI_FORMAT_R32G32B32A32_FLOAT ? 16 : 4)) {
        UINT rows = 0;
        UINT64 bytes = 0;
        device->GetCopyableFootprints(&desc, 0, 1, 0, &placed, &rows, &bytes, &size);
        if (!size || size == UINT64_MAX || rows != height || bytes != row_bytes ||
            placed.Footprint.RowPitch < row_bytes || placed.Footprint.Depth != 1 ||
            placed.Offset != 0 || UINT64{height - 1} * placed.Footprint.RowPitch + bytes > size)
            throw std::runtime_error("Invalid shared texture footprint");
    }

    void seed(ID3D12Resource* upload, const std::vector<unsigned char>& packed) const {
        const D3D12_RANGE empty{0, 0}, span{0, size};
        void* mapped = nullptr;
        check(upload->Map(0, &empty, &mapped), "Map shared texture upload");
        for (UINT row = 0; row < height; ++row)
            std::memcpy(static_cast<unsigned char*>(mapped) + size_t{row} * placed.Footprint.RowPitch,
                        packed.data() + size_t{row} * row_bytes, row_bytes);
        upload->Unmap(0, &span);
    }

    std::vector<unsigned char> packed(ID3D12Resource* readback) const {
        std::vector<unsigned char> bytes(row_bytes * height);
        const D3D12_RANGE empty{0, 0}, span{0, size};
        void* mapped = nullptr;
        check(readback->Map(0, &span, &mapped), "Map shared texture readback");
        for (UINT row = 0; row < height; ++row)
            std::memcpy(bytes.data() + size_t{row} * row_bytes,
                        static_cast<const unsigned char*>(mapped) + size_t{row} * placed.Footprint.RowPitch,
                        row_bytes);
        readback->Unmap(0, &empty);
        return bytes;
    }

    void transfer(ID3D12GraphicsCommandList* list, ID3D12Resource* image,
                  ID3D12Resource* staging, bool upload, const D3D12_BOX* region = nullptr) const {
        D3D12_TEXTURE_COPY_LOCATION native{};
        native.pResource = image;
        native.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        D3D12_TEXTURE_COPY_LOCATION linear{};
        linear.pResource = staging;
        linear.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        linear.PlacedFootprint = placed;
        const auto state = upload ? D3D12_RESOURCE_STATE_COPY_DEST : D3D12_RESOURCE_STATE_COPY_SOURCE;
        transition(list, image, D3D12_RESOURCE_STATE_COMMON, state);
        list->CopyTextureRegion(upload ? &native : &linear, region ? region->left : 0,
                                region ? region->top : 0, 0, upload ? &linear : &native, region);
        transition(list, image, state, D3D12_RESOURCE_STATE_COMMON);
    }
};

static void allocate_shared_texture(const Hardware& hardware, wchar_t** argv, TextureLease lease) {
    auto* device = hardware.device.Get();
    const auto desc = shared_texture_desc(dimension(argv[2]), dimension(argv[3]), lease);
    const auto cap = texture_cap(argv[4]);
    const auto info = device->GetResourceAllocationInfo(0, 1, &desc);
    if (!info.SizeInBytes || info.SizeInBytes == UINT64_MAX)
        throw std::runtime_error("Invalid shared texture allocation size");

    const SharedTextureCopy copy(device, desc);
    std::vector<unsigned char> packed(copy.row_bytes * copy.height);
    if (std::fread(packed.data(), 1, packed.size(), stdin) != packed.size() || std::ferror(stdin))
        throw std::runtime_error("Read shared texture seed");
    ComPtr<IDXGIAdapter3> adapter;
    check(hardware.dxgi.As(&adapter), "Query shared texture adapter");
    if (info.SizeInBytes > cap || !local_has_space(query(adapter.Get()), info.SizeInBytes)) {
        if (std::puts("VUMA-SHARED-TEXTURE/1\ndenied") == EOF || std::fflush(stdout) != 0)
            throw std::runtime_error("Report texture denial");
        return;
    }
    D3D12_HEAP_PROPERTIES heap{};
    heap.Type = D3D12_HEAP_TYPE_DEFAULT;
    heap.CreationNodeMask = heap.VisibleNodeMask = 1;
    ComPtr<ID3D12Resource> image;
    check(device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_SHARED, &desc, D3D12_RESOURCE_STATE_COMMON,
                                          nullptr, IID_PPV_ARGS(&image)), "Allocate shared texture");
    auto upload = buffer(device, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                               D3D12_RESOURCE_FLAG_NONE, copy.size);
    copy.seed(upload.Get(), packed);
    DirectBatch batch(device);
    copy.transfer(batch.commands(), image.Get(), upload.Get(), true);
    batch.finish();
    upload.Reset();
    if (hardware.debug_layer) validate_debug_messages(device);

    ComPtr<ID3D12Fence> producer, consumer;
    check(device->CreateFence(0, D3D12_FENCE_FLAG_SHARED, IID_PPV_ARGS(&producer)), "Create texture producer fence");
    check(device->CreateFence(0, D3D12_FENCE_FLAG_SHARED, IID_PPV_ARGS(&consumer)), "Create texture consumer fence");
    check(producer->Signal(1), "Publish completed texture upload");
    TextureHandle image_handle, ready_handle, done_handle;
    check(device->CreateSharedHandle(image.Get(), nullptr, GENERIC_ALL, argv[5], &image_handle.value), "Publish texture");
    check(device->CreateSharedHandle(producer.Get(), nullptr, GENERIC_ALL, argv[6], &ready_handle.value), "Publish texture producer");
    check(device->CreateSharedHandle(consumer.Get(), nullptr, GENERIC_ALL, argv[7], &done_handle.value), "Publish texture consumer");
    if (std::printf("VUMA-SHARED-TEXTURE/1\n%u %llu 1\n", unsigned(hardware.debug_layer), info.SizeInBytes) < 0 ||
        std::fflush(stdout) != 0)
        throw std::runtime_error("Report shared texture allocation");
    UINT64 ready = 1;
    auto command = std::fgetc(stdin);
    while (lease != TextureLease::Shared && command == 'E') {
        const auto limit = lease == TextureLease::FloatRenderCycle ? 33u : 2u;
        if (ready >= limit)
            throw std::runtime_error("Shared texture migration limit reached");
        if (consumer->GetCompletedValue() != ready)
            throw std::runtime_error("Shared texture eviction requires the completed consumer fence");
        auto readback = buffer(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                                     D3D12_RESOURCE_FLAG_NONE, copy.size);
        if (lease == TextureLease::CopyCycle || lease == TextureLease::RenderCycle || lease == TextureLease::FloatRenderCycle) {
            batch.reopen();
            copy.transfer(batch.commands(), image.Get(), readback.Get(), false);
            batch.finish();
            packed = copy.packed(readback.Get());
        }
        ID3D12Pageable* pages[]{image.Get()};
        check(device->Evict(1, pages), "Evict shared RGBA8 texture");
        if (std::puts("evicted") == EOF || std::fflush(stdout) != 0)
            throw std::runtime_error("Report shared texture eviction");
        command = std::fgetc(stdin);
        if (command == EOF && !std::ferror(stdin)) return;
        if (command != 'R' || !local_has_space(query(adapter.Get()), info.SizeInBytes))
            throw std::runtime_error("Shared texture restoration could not be admitted");
        check(device->MakeResident(1, pages), "Restore shared RGBA8 texture");
        batch.reopen();
        copy.transfer(batch.commands(), image.Get(), readback.Get(), false);
        batch.finish();
        if (copy.packed(readback.Get()) != packed)
            throw std::runtime_error("Restored shared texture data differs");
        readback.Reset();
        if (hardware.debug_layer) validate_debug_messages(device);
        ++ready;
        check(producer->Signal(ready), "Publish restored texture");
        if (std::printf("restored %llu %zu\n", ready, packed.size()) < 0 || std::fflush(stdout) != 0)
            throw std::runtime_error("Report restored texture");
        command = std::fgetc(stdin);
    }
    if (command != EOF || std::ferror(stdin))
        throw std::runtime_error("Unexpected shared texture retirement exchange");
    if (std::puts(consumer->GetCompletedValue() == ready ? "retired" : "consumer-incomplete") == EOF ||
        std::fflush(stdout) != 0) throw std::runtime_error("Report shared texture retirement");
}

static void consume_shared_texture(const Hardware& hardware, wchar_t** argv, UINT64 ready, TextureWrite write) {
    auto* device = hardware.device.Get();
    const auto image = open_texture_object<ID3D12Resource>(device, argv[2]);
    const auto producer = open_texture_object<ID3D12Fence>(device, argv[3]);
    const auto consumer = open_texture_object<ID3D12Fence>(device, argv[4]);
    if (!ready || producer->GetCompletedValue() != ready || consumer->GetCompletedValue() != ready - 1)
        throw std::runtime_error("Unexpected shared texture fence");
    const auto desc = image->GetDesc();
    if (desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || (desc.Format != DXGI_FORMAT_R8G8B8A8_UNORM && desc.Format != DXGI_FORMAT_R32G32B32A32_FLOAT) ||
        !desc.Width || !desc.Height || desc.Width > 256 || desc.Height > 256 ||
        desc.MipLevels != 1 || desc.DepthOrArraySize != 1 || desc.SampleDesc.Count != 1)
        throw std::runtime_error("Invalid shared texture shape");
    const SharedTextureCopy copy(device, desc);
    const auto readback = buffer(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                                 D3D12_RESOURCE_FLAG_NONE, copy.size);
    DirectBatch batch(device);
    ComPtr<ID3D12Resource> upload;
    ComPtr<ID3D12DescriptorHeap> render_views;
    if (write == TextureWrite::Copy || write == TextureWrite::Clear) {
        const UINT x = dimension(argv[6]), y = dimension(argv[7]);
        const UINT width = dimension(argv[8]), height = dimension(argv[9]);
        if (!width || !height || x + width > desc.Width || y + height > desc.Height)
            throw std::runtime_error("Invalid shared texture write rectangle");
        if (write == TextureWrite::Copy) {
            std::vector<unsigned char> replacement(copy.row_bytes * copy.height);
            if (std::fread(replacement.data(), 1, replacement.size(), stdin) != replacement.size() ||
                std::fgetc(stdin) != EOF || std::ferror(stdin))
                throw std::runtime_error("Read shared texture patch");
            upload = buffer(device, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                            D3D12_RESOURCE_FLAG_NONE, copy.size);
            copy.seed(upload.Get(), replacement);
            const D3D12_BOX region{x, y, 0, x + width, y + height, 1};
            copy.transfer(batch.commands(), image.Get(), upload.Get(), true, &region);
        } else {
            if (!(desc.Flags & D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET))
                throw std::runtime_error("Shared texture is not a render target");
            D3D12_DESCRIPTOR_HEAP_DESC views{};
            views.Type = D3D12_DESCRIPTOR_HEAP_TYPE_RTV;
            views.NumDescriptors = 1;
            check(device->CreateDescriptorHeap(&views, IID_PPV_ARGS(&render_views)), "Create shared texture RTV heap");
            const auto view = render_views->GetCPUDescriptorHandleForHeapStart();
            device->CreateRenderTargetView(image.Get(), nullptr, view);
            auto* list = batch.commands();
            const D3D12_RECT region{LONG(x), LONG(y), LONG(x + width), LONG(y + height)};
            const FLOAT color[]{1.0f, 0.0f, 1.0f, 1.0f};
            transition(list, image.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_RENDER_TARGET);
            list->ClearRenderTargetView(view, color, 1, &region);
            transition(list, image.Get(), D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COMMON);
        }
    }
    copy.transfer(batch.commands(), image.Get(), readback.Get(), false);
    batch.finish();
    if (hardware.debug_layer) validate_debug_messages(device);
    const auto bytes = copy.packed(readback.Get());
    if (std::printf("VUMA-TEXTURE-CONSUMER/1\n%u\n", unsigned(hardware.debug_layer)) < 0 ||
        std::fwrite(bytes.data(), 1, bytes.size(), stdout) != bytes.size())
        throw std::runtime_error("Report shared texture bytes");
    if (write != TextureWrite::Inspect) check(consumer->Signal(ready), "Complete texture consumer use");
    if (std::fflush(stdout) != 0) throw std::runtime_error("Flush shared texture reply");
}

int wmain(int argc, wchar_t** argv) {
    try {
        const std::wstring_view command = argc > 1 ? argv[1] : L"";
        const bool staging = command == L"--sample-staging-size" || command == L"--float-target-staging-size";
        if (argc == 4 && (staging || command == L"--sample-allocation-size" || command == L"--float-target-allocation-size")) {
            if (_setmode(_fileno(stdout), _O_BINARY) < 0)
                throw std::runtime_error("Set texture size stream binary");
            const auto lease = (command == L"--sample-allocation-size" || command == L"--sample-staging-size") ? TextureLease::Shared : TextureLease::FloatRenderCycle;
            const auto desc = shared_texture_desc(dimension(argv[2]), dimension(argv[3]), lease);
            const auto hardware = select_hardware();
            const auto buffer_layout = staging
                ? buffer_desc(SharedTextureCopy(hardware.device.Get(), desc).size, D3D12_RESOURCE_FLAG_NONE)
                : desc;
            const auto info = hardware.device->GetResourceAllocationInfo(0, 1, &buffer_layout);
            if (!info.SizeInBytes || info.SizeInBytes == UINT64_MAX ||
                std::printf("%llu\n", info.SizeInBytes) < 0 || std::fflush(stdout) != 0)
                throw std::runtime_error("Report texture allocation size");
            return 0;
        }
        if (argc == 8 && (command == L"--allocate-shared" || command == L"--cycle-shared" ||
                          command == L"--cycle-shared-writable" || command == L"--cycle-shared-render-target" || command == L"--cycle-shared-float-target")) {
            if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0)
                throw std::runtime_error("Set shared texture streams binary");
            const auto lease = command == L"--cycle-shared-float-target" ? TextureLease::FloatRenderCycle :
                               command == L"--cycle-shared-render-target" ? TextureLease::RenderCycle :
                               command == L"--cycle-shared-writable" ? TextureLease::CopyCycle :
                               command == L"--cycle-shared" ? TextureLease::ImmutableCycle : TextureLease::Shared;
            allocate_shared_texture(select_hardware(), argv, lease);
            return 0;
        }
        const bool consume = (argc == 5 || argc == 6) && command == L"--consume-shared";
        const bool inspect = argc == 6 && command == L"--inspect-shared";
        const bool patch = argc == 10 && command == L"--patch-shared";
        const bool clear = argc == 10 && command == L"--clear-shared";
        if (consume || inspect || patch || clear) {
            if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0)
                throw std::runtime_error("Set shared texture streams binary");
            const auto write = patch ? TextureWrite::Copy : clear ? TextureWrite::Clear : inspect ? TextureWrite::Inspect : TextureWrite::None;
            consume_shared_texture(select_hardware(), argv, argc >= 6 ? texture_cap(argv[5]) : 1, write);
            return 0;
        }
        const bool bc1_mips = argc == 6 && std::wstring_view(argv[1]) == L"--bc1-mips";
        const bool multi = bc1_mips || (argc == 6 && std::wstring_view(argv[1]) == L"--mips");
        const bool bc1 = bc1_mips || (argc == 8 && std::wstring_view(argv[1]) == L"--bc1");
        if (!multi && !bc1 && argc != 7) throw std::runtime_error("Expected a rectangle or a mip chain");
        const int base = (multi || bc1) ? 2 : 1;
        const auto width = dimension(argv[base]), height = dimension(argv[base + 1]);
        const auto levels = multi ? dimension(argv[4]) : 1;
        const auto selected = multi ? dimension(argv[5]) : 0;
        if (bc1 && ((width | height) % 4 != 0))
            throw std::runtime_error("BC1 base dimensions must align to blocks");
        const auto mips = shape(width, height, levels, bc1);
        if (selected >= levels) throw std::runtime_error("Invalid target mip");
        D3D12_BOX box{};
        if (!multi) {
            const auto x = dimension(argv[base + 2]), y = dimension(argv[base + 3]);
            const auto patch_width = dimension(argv[base + 4]), patch_height = dimension(argv[base + 5]);
            if (!patch_width || !patch_height || x + patch_width > width || y + patch_height > height)
                throw std::runtime_error("Invalid texture rectangle");
            if (bc1 && ((x | y | patch_width | patch_height) % 4 != 0))
                throw std::runtime_error("BC1 dimensions and rectangles must align to blocks");
            box = {x, y, 0, x + patch_width, y + patch_height, 1};
        }
        const auto bytes = mips.back().packed_offset + mips.back().packed_size + mips[selected].packed_size;
        std::vector<unsigned char> input(bytes);
        if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0 ||
            std::fread(input.data(), 1, input.size(), stdin) != input.size() ||
            std::fgetc(stdin) != EOF || std::ferror(stdin))
            throw std::runtime_error("Invalid texture payload");
        run(mips, selected, multi ? nullptr : &box, input, bc1);
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
