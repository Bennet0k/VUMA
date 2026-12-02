// SPDX-License-Identifier: MPL-2.0

#include "budget.hpp"
#include "direct_batch.hpp"
#include <fcntl.h>
#include <io.h>

static constexpr UINT Width = 17;
static constexpr UINT Height = 11;
static constexpr UINT RowBytes = 4 * Width;
using Image = std::array<unsigned char, RowBytes * Height>;

static D3D12_RESOURCE_DESC image_desc() {
    D3D12_RESOURCE_DESC desc{};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    desc.Width = Width;
    desc.Height = Height;
    desc.DepthOrArraySize = 1;
    desc.MipLevels = 1;
    desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    desc.SampleDesc.Count = 1;
    return desc;
}

class PinnedImage {
public:
    PinnedImage(ID3D12Device* device, const D3D12_RESOURCE_DESC& desc, const Image& input) {
        D3D12_HEAP_PROPERTIES heap{};
        heap.Type = D3D12_HEAP_TYPE_DEFAULT;
        heap.CreationNodeMask = heap.VisibleNodeMask = 1;
        check(device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc,
                                              D3D12_RESOURCE_STATE_COMMON, nullptr,
                                              IID_PPV_ARGS(&image)), "Create pinned image");
        UINT rows = 0;
        UINT64 row_bytes = 0;
        device->GetCopyableFootprints(&desc, 0, 1, 0, &placed, &rows, &row_bytes, &total);
        if (!total || total == UINT64_MAX || rows != Height || row_bytes != RowBytes ||
            placed.Offset != 0 || placed.Footprint.RowPitch < RowBytes)
            throw std::runtime_error("Invalid pinned texture footprint");
        upload = buffer(device, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                        D3D12_RESOURCE_FLAG_NONE, total);
        readback = buffer(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                          D3D12_RESOURCE_FLAG_NONE, total);
        const D3D12_RANGE empty{0, 0}, span{0, total};
        void* mapped = nullptr;
        check(upload->Map(0, &empty, &mapped), "Map texture upload");
        auto* bytes = static_cast<unsigned char*>(mapped);
        for (UINT row = 0; row < Height; ++row)
            std::memcpy(bytes + row * placed.Footprint.RowPitch, input.data() + row * RowBytes, RowBytes);
        upload->Unmap(0, &span);
    }

    void record(ID3D12GraphicsCommandList* list, bool write) const {
        D3D12_TEXTURE_COPY_LOCATION native{};
        native.pResource = image.Get();
        native.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        D3D12_TEXTURE_COPY_LOCATION linear{};
        linear.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        linear.PlacedFootprint = placed;
        if (write) {
            linear.pResource = upload.Get();
            transition(list, image.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
            list->CopyTextureRegion(&native, 0, 0, 0, &linear, nullptr);
        }
        transition(list, image.Get(), write ? D3D12_RESOURCE_STATE_COPY_DEST : D3D12_RESOURCE_STATE_COMMON,
                   D3D12_RESOURCE_STATE_COPY_SOURCE);
        linear.pResource = readback.Get();
        list->CopyTextureRegion(&linear, 0, 0, 0, &native, nullptr);
        transition(list, image.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
    }

    Image read() const {
        Image result{};
        const D3D12_RANGE empty{0, 0}, span{0, total};
        void* mapped = nullptr;
        check(readback->Map(0, &span, &mapped), "Map pinned texture readback");
        const auto* bytes = static_cast<const unsigned char*>(mapped);
        for (UINT row = 0; row < Height; ++row)
            std::memcpy(result.data() + row * RowBytes, bytes + row * placed.Footprint.RowPitch, RowBytes);
        readback->Unmap(0, &empty);
        return result;
    }

private:
    ComPtr<ID3D12Resource> image, upload, readback;
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT placed{};
    UINT64 total = 0;
};

static void run(const std::array<Bytes, 2>& input, const Image& image) {
    const auto hardware = select_hardware();
    auto* device = hardware.device.Get();
    ComPtr<IDXGIAdapter3> adapter;
    check(hardware.dxgi.As(&adapter), "Query IDXGIAdapter3");
    const auto buffer_layout = buffer_desc(Payload, D3D12_RESOURCE_FLAG_NONE);
    const auto image_layout = image_desc();
    const auto buffer_bytes = device->GetResourceAllocationInfo(0, 1, &buffer_layout).SizeInBytes;
    const auto image_bytes = device->GetResourceAllocationInfo(0, 1, &image_layout).SizeInBytes;
    constexpr UINT64 MaximumObjectBytes = 4 * 1024 * 1024;
    if (!buffer_bytes || !image_bytes || buffer_bytes > MaximumObjectBytes || image_bytes > MaximumObjectBytes ||
        !local_has_space(query(adapter.Get()), buffer_bytes + image_bytes))
        throw std::runtime_error("Insufficient mixed-allocation headroom");

    const auto local_buffer = [&] {
        return buffer(device, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_FLAG_NONE);
    };
    const auto existing = local_buffer();
    const PinnedImage pinned(device, image_layout, image);
    const auto upload = buffer(device, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                               D3D12_RESOURCE_FLAG_NONE, 2 * Payload);
    const auto readback = buffer(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                                 D3D12_RESOURCE_FLAG_NONE);
    const D3D12_RANGE empty{0, 0}, input_range{0, 2 * Payload}, output_range{0, Payload};
    void* mapped = nullptr;
    check(upload->Map(0, &empty, &mapped), "Map mixed session upload");
    std::memcpy(mapped, input.data(), 2 * Payload);
    upload->Unmap(0, &input_range);

    DirectBatch batch(device);
    auto* list = batch.commands();
    const auto record_buffer = [&](ID3D12Resource* resource, bool write, UINT offset) {
        if (write) {
            transition(list, resource, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
            list->CopyBufferRegion(resource, 0, upload.Get(), offset, Payload);
        }
        transition(list, resource, write ? D3D12_RESOURCE_STATE_COPY_DEST : D3D12_RESOURCE_STATE_COMMON,
                   D3D12_RESOURCE_STATE_COPY_SOURCE);
        list->CopyBufferRegion(readback.Get(), 0, resource, 0, Payload);
        transition(list, resource, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
    };
    std::array<Bytes, 3> buffer_outputs{};
    std::array<Image, 3> image_outputs{};
    const auto finish = [&](unsigned pass) {
        pinned.record(list, pass == 0);
        batch.finish();
        check(readback->Map(0, &output_range, &mapped), "Map mixed buffer readback");
        std::memcpy(buffer_outputs[pass].data(), mapped, Payload);
        readback->Unmap(0, &empty);
        image_outputs[pass] = pinned.read();
    };

    record_buffer(existing.Get(), true, 0);
    finish(0);
    std::printf("VUMA-MIXED/1 %u %llu %llu %llu\n", unsigned(hardware.debug_layer),
                buffer_bytes, image_bytes, batch.last_fence());
    print_budget(query(adapter.Get()));
    if (std::fflush(stdout) != 0) throw std::runtime_error("Cannot report mixed session budget");
    const int choice = std::fgetc(stdin);
    if ((choice != 'E' && choice != 'S') || std::fgetc(stdin) != EOF || std::ferror(stdin))
        throw std::runtime_error("Invalid mixed admission decision");

    batch.reopen();
    ComPtr<ID3D12Resource> newcomer;
    if (choice == 'E') {
        ID3D12Pageable* evicted[]{existing.Get()};
        check(device->Evict(1, evicted), "Evict completed buffer while texture stays resident");
        if (!local_has_space(query(adapter.Get()), buffer_bytes))
            throw std::runtime_error("Insufficient mixed-session budget for newcomer");
        newcomer = local_buffer();
        record_buffer(newcomer.Get(), true, Payload);
    } else {
        list->CopyBufferRegion(readback.Get(), 0, upload.Get(), Payload, Payload);
    }
    finish(1);

    if (newcomer) {
        ID3D12Pageable* evicted[]{newcomer.Get()};
        ID3D12Pageable* restored[]{existing.Get()};
        check(device->Evict(1, evicted), "Evict completed newcomer");
        if (!local_has_space(query(adapter.Get()), buffer_bytes))
            throw std::runtime_error("Insufficient mixed-session budget for restoration");
        check(device->MakeResident(1, restored), "Restore the buffer");
    }
    batch.reopen();
    record_buffer(existing.Get(), false, 0);
    finish(2);

    if (hardware.debug_layer) validate_debug_messages(device);
    std::printf("VUMA-MIXED-RESULT/1 %c %llu\n", choice, batch.last_fence());
    for (unsigned pass = 0; pass < buffer_outputs.size(); ++pass) {
        if (std::fwrite(buffer_outputs[pass].data(), 1, Payload, stdout) != Payload ||
            std::fwrite(image_outputs[pass].data(), 1, image_outputs[pass].size(), stdout) != image_outputs[pass].size())
            throw std::runtime_error("Cannot report mixed readback");
    }
    if (std::fflush(stdout) != 0) throw std::runtime_error("Cannot flush mixed readback");
}

int main() {
    try {
        std::array<Bytes, 2> buffers{};
        Image image{};
        if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0 ||
            std::fread(buffers.data(), sizeof(Bytes), buffers.size(), stdin) != buffers.size() ||
            std::fread(image.data(), 1, image.size(), stdin) != image.size() || std::ferror(stdin))
            throw std::runtime_error("Invalid mixed session payload");
        run(buffers, image);
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
