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

static void run(UINT width, UINT height, const D3D12_BOX& box, const std::vector<unsigned char>& input) {
    const auto hardware = select_hardware();
    const auto& device = hardware.device;
    D3D12_RESOURCE_DESC desc{};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    desc.Width = width;
    desc.Height = height;
    desc.DepthOrArraySize = 1;
    desc.MipLevels = 1;
    desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    desc.SampleDesc.Count = 1;

    D3D12_PLACED_SUBRESOURCE_FOOTPRINT placed{};
    UINT rows = 0;
    UINT64 row_bytes = 0, total = 0;
    device->GetCopyableFootprints(&desc, 0, 1, 0, &placed, &rows, &row_bytes, &total);
    if (!total || rows != height || row_bytes != width * 4 || placed.Offset != 0 ||
        placed.Footprint.RowPitch < row_bytes || placed.Footprint.Depth != 1)
        throw std::runtime_error("Unexpected RGBA8 copy footprint");
    const auto footprint = placed.Footprint;
    const auto image_bytes = size_t{row_bytes} * rows;

    D3D12_HEAP_PROPERTIES heap{};
    heap.Type = D3D12_HEAP_TYPE_DEFAULT;
    heap.CreationNodeMask = heap.VisibleNodeMask = 1;
    ComPtr<ID3D12Resource> texture;
    check(device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST,
                                           nullptr, IID_PPV_ARGS(&texture)), "Create RGBA8 texture");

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
        for (UINT row = 0; row < rows; ++row)
            std::memcpy(destination + size_t{row} * footprint.RowPitch,
                        input.data() + pass * image_bytes + size_t{row} * row_bytes, row_bytes);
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
    native.SubresourceIndex = 0;

    D3D12_TEXTURE_COPY_LOCATION linear{};
    linear.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
    linear.PlacedFootprint = placed;
    for (unsigned pass = 0; pass < upload.size(); ++pass) {
        linear.pResource = upload[pass].Get();
        if (pass == 0) {
            list->CopyTextureRegion(&native, 0, 0, 0, &linear, nullptr);
        } else {
            transition(list.Get(), texture.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE,
                       D3D12_RESOURCE_STATE_COPY_DEST);
            list->CopyTextureRegion(&native, box.left, box.top, 0, &linear, &box);
        }
        transition(list.Get(), texture.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE);
        linear.pResource = readback[pass].Get();
        list->CopyTextureRegion(&linear, 0, 0, 0, &native, nullptr);
    }
    check(list->Close(), "Close texture list");
    check(fence->SetEventOnCompletion(1, event.value), "Register texture fence");
    ID3D12CommandList* submission[]{list.Get()};
    queue->ExecuteCommandLists(1, submission);
    if (FAILED(queue->Signal(fence.Get(), 1)) || WaitForSingleObject(event.value, 15000) != WAIT_OBJECT_0 ||
        fence->GetCompletedValue() != 1 || FAILED(device->GetDeviceRemovedReason()))
        abort_submission("Texture copy fence failed");

    std::vector<unsigned char> packed(input.size());
    for (unsigned pass = 0; pass < readback.size(); ++pass) {
        void* mapped = nullptr;
        check(readback[pass]->Map(0, &span, &mapped), "Map texture readback");
        const auto* source = static_cast<const unsigned char*>(mapped);
        for (UINT row = 0; row < rows; ++row)
            std::memcpy(packed.data() + pass * image_bytes + size_t{row} * row_bytes,
                        source + size_t{row} * footprint.RowPitch, row_bytes);
        readback[pass]->Unmap(0, &empty);
    }
    if (hardware.debug_layer) validate_debug_messages(device.Get());
    if (std::printf("VUMA-TEXTURE/1\n%u %u 1\n", unsigned(hardware.debug_layer), footprint.RowPitch) < 0 ||
        std::fwrite(packed.data(), 1, packed.size(), stdout) != packed.size() || std::fflush(stdout) != 0)
        throw std::runtime_error("Cannot report texture copy");
}

int wmain(int argc, wchar_t** argv) {
    try {
        if (argc != 7) throw std::runtime_error("Expected width, height, x, y, patch width and patch height");
        const auto width = dimension(argv[1]), height = dimension(argv[2]);
        const auto x = dimension(argv[3]), y = dimension(argv[4]);
        const auto patch_width = dimension(argv[5]), patch_height = dimension(argv[6]);
        if (!width || !height || !patch_width || !patch_height || x + patch_width > width || y + patch_height > height)
            throw std::runtime_error("Invalid texture rectangle");
        std::vector<unsigned char> input(size_t{width} * height * 8);
        if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0 ||
            std::fread(input.data(), 1, input.size(), stdin) != input.size() ||
            std::fgetc(stdin) != EOF || std::ferror(stdin))
            throw std::runtime_error("Invalid texture payload");
        run(width, height, D3D12_BOX{x, y, 0, x + patch_width, y + patch_height, 1}, input);
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
