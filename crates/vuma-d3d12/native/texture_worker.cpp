// SPDX-License-Identifier: MPL-2.0

#include "compute.hpp"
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

int wmain(int argc, wchar_t** argv) {
    try {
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
