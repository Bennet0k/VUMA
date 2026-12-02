// SPDX-License-Identifier: MPL-2.0

#include "../../crates/vuma-d3d12/native/compute.hpp"
#include <string_view>

int wmain(int argc, wchar_t** argv) {
    try {
        const bool warp = argc == 3 && std::wstring_view(argv[2]) == L"--warp";
        if (argc != 2 && !warp) throw std::runtime_error("Usage: buffer-probe <shader.dxil> [--warp]");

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
