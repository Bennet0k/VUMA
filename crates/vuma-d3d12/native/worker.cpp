// SPDX-License-Identifier: MPL-2.0

#include "compute.hpp"
#include <fcntl.h>
#include <io.h>

int wmain(int argc, wchar_t** argv) {
    try {
        if (argc != 2) throw std::runtime_error("Usage: vuma-d3d12-worker <shader.dxil>");
        if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0)
            throw std::runtime_error("Cannot configure the worker pipes");

        Bytes input{};
        if (std::fread(input.data(), 1, input.size(), stdin) != input.size() ||
            std::fgetc(stdin) != EOF || std::ferror(stdin))
            throw std::runtime_error("Expected exactly 4096 binary input bytes");

        const auto result = run_compute(argv[1], input);
        char adapter[512]{};
        if (!WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, result.adapter.Description, -1,
                                 adapter, sizeof(adapter), nullptr, nullptr))
            throw std::runtime_error("Cannot encode D3D12 adapter name");

        if (std::printf("VUMA-D3D12/1\n%s\n%u %llu %u %u %u %u %u\n", adapter,
                        static_cast<unsigned>(result.debug_layer), result.completed_fence,
                        result.uploads, result.upload_bytes, result.readbacks,
                        result.readback_bytes, result.dispatches) < 0 ||
            std::fwrite(result.output.data(), 1, result.output.size(), stdout) != result.output.size() ||
            std::fflush(stdout) != 0)
            throw std::runtime_error("Cannot return D3D12 completion frame");
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
