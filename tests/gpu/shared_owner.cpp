// SPDX-License-Identifier: MPL-2.0

#include "../../crates/vuma-d3d12/native/direct_batch.hpp"
#include <string>
#include <string_view>

static Bytes pattern(unsigned seed) {
    Bytes out{};
    for (size_t i = 0; i < out.size(); ++i)
        out[i] = static_cast<unsigned char>((i * seed + 19) % 251);
    return out;
}

int main(int argc, char** argv) {
    try {
        const auto hardware = select_hardware();
        const auto& device = hardware.device;
        D3D12_HEAP_PROPERTIES heap{};
        heap.Type = D3D12_HEAP_TYPE_DEFAULT;
        heap.CreationNodeMask = heap.VisibleNodeMask = 1;
        const bool windows = argc == 2 && std::string_view(argv[1]) == "--windows";
        const bool window = windows || (argc == 2 && std::string_view(argv[1]) == "--window");
        const UINT64 total = window ? 3 * Payload : Payload;
        const auto desc = buffer_desc(total, D3D12_RESOURCE_FLAG_NONE);
        ComPtr<ID3D12Resource> source;
        check(device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_SHARED, &desc,
                                              D3D12_RESOURCE_STATE_COMMON, nullptr,
                                              IID_PPV_ARGS(&source)), "Create caller buffer");
        ComPtr<ID3D12Fence> fence, returned;
        check(device->CreateFence(0, D3D12_FENCE_FLAG_SHARED, IID_PPV_ARGS(&fence)), "Create owner fence");
        check(device->CreateFence(0, D3D12_FENCE_FLAG_SHARED, IID_PPV_ARGS(&returned)), "Create return fence");
        const auto suffix = std::to_wstring(GetCurrentProcessId()) + L"-" + std::to_wstring(GetTickCount64());
        const auto resource_name = L"Local\\VUMA-shared-buffer-" + suffix;
        const auto fence_name = L"Local\\VUMA-shared-fence-" + suffix;
        const auto return_name = L"Local\\VUMA-shared-return-" + suffix;
        struct Names {
            HANDLE resource{}, fence{}, returned{};
            ~Names() {
                if (returned) CloseHandle(returned);
                if (fence) CloseHandle(fence);
                if (resource) CloseHandle(resource);
            }
        } named;
        check(device->CreateSharedHandle(source.Get(), nullptr, GENERIC_ALL, resource_name.c_str(),
                                         &named.resource), "Share caller buffer");
        check(device->CreateSharedHandle(fence.Get(), nullptr, GENERIC_ALL, fence_name.c_str(),
                                         &named.fence), "Share owner fence");
        check(device->CreateSharedHandle(returned.Get(), nullptr, GENERIC_ALL, return_name.c_str(),
                                         &named.returned), "Share return fence");
        const auto upload = buffer(device.Get(), D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ,
                                   D3D12_RESOURCE_FLAG_NONE);
        const auto readback = buffer(device.Get(), D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                                     D3D12_RESOURCE_FLAG_NONE, total);
        const D3D12_RANGE span{0, Payload}, empty{0, 0};
        DirectBatch batch(device.Get());
        const bool benchmark = argc == 2 && std::string_view(argv[1]) == "--benchmark";
        if (argc != 1 && !benchmark && !window) throw std::runtime_error("Invalid shared owner mode");
        const unsigned rounds = benchmark ? 40 : (window && !windows ? 1 : 3);
        for (unsigned round = 1; round <= rounds; ++round) {
            constexpr std::array<UINT64, 3> offsets{Payload, 0, 2 * Payload};
            const UINT64 base = windows ? offsets[round - 1] : (window ? Payload : 0);
            const auto expected = pattern(round == 1 ? 13 : 7);
            void* ptr = nullptr;
            check(upload->Map(0, &empty, &ptr), "Map caller upload");
            std::memcpy(ptr, expected.data(), expected.size());
            upload->Unmap(0, &span);
            if (batch.last_fence()) batch.reopen();
            auto* list = batch.commands();
            transition(list, source.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
            for (UINT64 offset = 0; offset < total; offset += Payload)
                list->CopyBufferRegion(source.Get(), offset, upload.Get(), 0, Payload);
            transition(list, source.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON);
            batch.finish();
            check(fence->Signal(round), "Publish owner fence");
            if (std::printf("%ls %ls %ls %u\n", resource_name.c_str(), fence_name.c_str(), return_name.c_str(),
                            round) < 0 || std::fflush(stdout) != 0) throw std::runtime_error("Report owner names");
            const int ack = std::fgetc(stdin);
            if (ack != 'V' && ack != 'W' && ack != 'P')
                throw std::runtime_error("Missing transfer acknowledgement");
            if (returned->GetCompletedValue() != (ack != 'V' ? round : 0))
                throw std::runtime_error("Owner did not observe the expected return fence");
            auto result = ack == 'W' ? pattern(29) : expected;
            if (ack == 'P') {
                std::memset(result.data() + 16, 0x7f, 32);
                std::memset(result.data() + 2048, 0xb5, 16);
            }
            batch.reopen();
            list = batch.commands();
            transition(list, source.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
            list->CopyBufferRegion(readback.Get(), 0, source.Get(), 0, total);
            transition(list, source.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
            batch.finish();
            const D3D12_RANGE whole{0, total};
            check(readback->Map(0, &whole, &ptr), "Map owner readback");
            const auto* memory = static_cast<const unsigned char*>(ptr);
            bool unchanged = true;
            for (UINT64 offset = 0; offset < total; offset += Payload) {
                const auto& wanted = offset == base ? result : expected;
                unchanged = unchanged && std::memcmp(memory + offset, wanted.data(), wanted.size()) == 0;
            }
            readback->Unmap(0, &empty);
            if (!unchanged) throw std::runtime_error("Unexpected data after caller ownership returned");
            if (hardware.debug_layer) validate_debug_messages(device.Get());
        }
        if (std::printf("owner-verified %u\n", unsigned(hardware.debug_layer)) < 0 ||
            std::fflush(stdout) != 0) throw std::runtime_error("Report owner verification");
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
