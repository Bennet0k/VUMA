// SPDX-License-Identifier: MPL-2.0

#include "../../crates/vuma-adapter/include/vuma_adapter.h"
#include <windows.h>
#include <array>
#include <cstdio>
#include <cstring>

template <class Function>
Function load(HMODULE dll, const char* name) {
    auto symbol = GetProcAddress(dll, name);
    Function function = nullptr;
    static_assert(sizeof(function) == sizeof(symbol));
    std::memcpy(&function, &symbol, sizeof(function));
    return function;
}

int wmain(int argc, wchar_t** argv) {
    if (argc != 5 && argc != 6) return 1;
    const auto dll = LoadLibraryW(argv[1]);
    if (!dll) return 2;
    const auto version = load<decltype(&vuma_adapter_abi_version)>(dll, "vuma_adapter_abi_version");
    const auto transform = load<decltype(&vuma_adapter_transform)>(dll, "vuma_adapter_transform");
    if (!version || !transform || version() != 1) return 3;
    const auto utf8 = [](const wchar_t* path, auto& output) {
        return WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, path, -1,
                                   output.data(), static_cast<int>(output.size()), nullptr, nullptr);
    };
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
    if (argc == 6) {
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
    FreeLibrary(dll);
    std::printf("abi=1 bytes_verified=%zu fallback=verified invalid_length=verified debug_required=%d\n",
                input.size(), mode == VUMA_D3D12_REQUIRE_DEBUG);
    return 0;
}
