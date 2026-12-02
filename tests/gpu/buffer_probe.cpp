// SPDX-License-Identifier: MPL-2.0

#include "../../crates/vuma-d3d12/native/compute.hpp"
#include <string_view>

static void list_adapters() {
    ComPtr<IDXGIFactory4> factory;
    check(CreateDXGIFactory1(IID_PPV_ARGS(&factory)), "CreateDXGIFactory1");
    for (const auto& info : physical_adapters(factory.Get())) {
        const auto supported = SUCCEEDED(D3D12CreateDevice(info.adapter.Get(), D3D_FEATURE_LEVEL_11_0,
                                                          __uuidof(ID3D12Device), nullptr));
        std::wprintf(L"index=%u | vendor=0x%04X | device=0x%04X | d3d12=%ls | %ls\n",
                     info.index, info.desc.VendorId, info.desc.DeviceId,
                     supported ? L"supported" : L"unavailable", info.desc.Description);
    }
}

int wmain(int argc, wchar_t** argv) {
    try {
        if (argc == 2 && std::wstring_view(argv[1]) == L"--list-adapters") {
            list_adapters();
            return 0;
        }
        const bool warp = argc == 3 && std::wstring_view(argv[2]) == L"--warp";
        if (argc != 2 && !warp) throw std::runtime_error("Usage: buffer-probe <shader.dxil> [--warp] or buffer-probe --list-adapters");

        Bytes input{};
        for (size_t i = 0; i < input.size(); ++i)
            input[i] = static_cast<unsigned char>(i % 251);
        const auto result = run_compute(argv[1], input, warp);
        for (size_t i = 0; i < input.size(); ++i) {
            auto expected = input[i];
            if (i < 2048) ++expected;
            if (i >= 1024 && i < 3072) expected ^= 0xa5;
            if (result.output[i] != expected)
                throw std::runtime_error("GPU output differs from expected bytes");
        }

        std::wprintf(L"%ls adapter: %ls\n", warp ? L"Software WARP" : L"Hardware", result.adapter.Description);
        std::wprintf(L"Debug layer: %ls\n", result.debug_layer ? L"enabled" : L"unavailable");
        std::wprintf(L"Tiled resources tier: %d | UMA: %d | CacheCoherentUMA: %d | GPU upload heap: %ls\n",
                     result.tiled_resources, result.uma, result.coherent_uma,
                     result.gpu_upload_heap < 0 ? L"unreported" : result.gpu_upload_heap ? L"supported" : L"unsupported");
        std::wprintf(L"PASS | %u correct bytes | %u dispatches | %u upload (%u B) | %u final readback (%u B)\n",
                     Payload, result.dispatches, result.uploads, result.upload_bytes,
                     result.readbacks, result.readback_bytes);
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
