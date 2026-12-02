// SPDX-License-Identifier: MPL-2.0

#include "../../crates/vuma-adapter/include/vuma_adapter.h"
#include <windows.h>
#include <array>
#include <cstdio>
#include <cstring>
#include <string_view>

template <class Function>
Function load(HMODULE dll, const char* name) {
    auto symbol = GetProcAddress(dll, name);
    Function function = nullptr;
    static_assert(sizeof(function) == sizeof(symbol));
    std::memcpy(&function, &symbol, sizeof(function));
    return function;
}

static int utf8(const wchar_t* path, std::array<char, 32769>& output) {
    return WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, path, -1,
                               output.data(), static_cast<int>(output.size()), nullptr, nullptr);
}

static bool verify_queue(HMODULE dll, const wchar_t* worker_path, const char* shader, size_t shader_length,
                         uint32_t mode, bool fail_second) {
    const auto open = load<decltype(&vuma_adapter_queue_open)>(dll, "vuma_adapter_queue_open");
    const auto transform = load<decltype(&vuma_adapter_queue_transform)>(dll, "vuma_adapter_queue_transform");
    const auto close = load<decltype(&vuma_adapter_queue_close)>(dll, "vuma_adapter_queue_close");
    const auto reference = load<decltype(&vuma_adapter_transform)>(dll, "vuma_adapter_transform");
    if (!open || !transform || !close || !reference) return false;
    std::array<char, 32769> worker{};
    const int worker_length = utf8(worker_path, worker);
    if (worker_length <= 1) return false;
    uint64_t handle = 0;
    if (open(mode, reinterpret_cast<const uint8_t*>(worker.data()), static_cast<size_t>(worker_length - 1),
             reinterpret_cast<const uint8_t*>(shader), shader_length, &handle) != VUMA_OK || !handle)
        return false;
    std::array<uint8_t, VUMA_QUEUE_BATCH_BYTES> actual{};
    for (size_t i = 0; i < actual.size(); ++i) actual[i] = static_cast<uint8_t>(i * 13 + i / VUMA_BUFFER_BYTES);
    const vuma_queue_receipt untouched{777, 888, 999};
    for (unsigned step = 1; step <= 3; ++step) {
        vuma_queue_receipt receipt = untouched;
        auto expected = actual;
        for (size_t offset = 0; offset < expected.size(); offset += VUMA_BUFFER_BYTES) {
            if (reference(expected.data() + offset, VUMA_BUFFER_BYTES, VUMA_REFERENCE, nullptr, 0, nullptr, 0) != VUMA_OK)
                return false;
        }
        const auto before = actual;
        const auto result = transform(handle, actual.data(), actual.size(), &receipt);
        if (fail_second && step == 2) {
            if (result != VUMA_HARDWARE_ERROR || actual != before ||
                std::memcmp(&receipt, &untouched, sizeof(receipt)) != 0) return false;
        } else {
            const bool restarted = fail_second && step == 3;
            const auto sequence = restarted ? 1u : step;
            if (result != VUMA_OK || actual != expected || receipt.generation != (restarted ? 2u : 1u) ||
                receipt.copy_fence != 4 * sequence || receipt.compute_fence != 2 * sequence) return false;
        }
    }
    const auto before_close = actual;
    auto receipt = untouched;
    return close(handle) == VUMA_OK && close(handle) == VUMA_INVALID_ARGUMENT &&
           transform(handle, actual.data(), actual.size(), &receipt) == VUMA_INVALID_ARGUMENT &&
           actual == before_close && std::memcmp(&receipt, &untouched, sizeof(receipt)) == 0;
}

static bool verify_residency(HMODULE dll, const wchar_t* worker_path, uint32_t mode) {
    static_assert(sizeof(vuma_residency_request) == 4112);
    static_assert(sizeof(vuma_residency_receipt) == 40);
    const auto run = load<decltype(&vuma_adapter_residency_pair)>(dll, "vuma_adapter_residency_pair");
    std::array<char, 32769> worker{};
    const int length = utf8(worker_path, worker);
    if (!run || length <= 1) return false;
    const auto* path = reinterpret_cast<const uint8_t*>(worker.data());
    std::array<vuma_residency_request, 4> requests{};
    std::array<vuma_residency_receipt, 4> receipts{};
    for (size_t i = 0; i < requests.size(); ++i) {
        requests[i].slot = i == 1 ? 1u : 0u;
        requests[i].local_cap = i == 2 ? 0 : 65536;
        for (size_t j = 0; j < VUMA_BUFFER_BYTES; ++j)
            requests[i].bytes[j] = static_cast<uint8_t>((j * (i + 2) + i) % 251);
    }
    const auto input = requests;
    std::memset(receipts.data(), 0x5a, sizeof(receipts));
    const auto before = receipts;
    const uint8_t missing[]{'?', ':'};
    if (run(mode, missing, sizeof(missing), requests.data(), requests.size(), receipts.data()) != VUMA_HARDWARE_ERROR ||
        std::memcmp(receipts.data(), before.data(), sizeof(receipts)) != 0) return false;
    requests.back().slot = 2;
    if (run(mode, path, length - 1, requests.data(), requests.size(), receipts.data()) != VUMA_INVALID_ARGUMENT ||
        std::memcmp(receipts.data(), before.data(), sizeof(receipts)) != 0) return false;
    requests.back().slot = input.back().slot;
    if (run(mode, path, length - 1, requests.data(), requests.size(), receipts.data()) != VUMA_OK ||
        std::memcmp(requests.data(), input.data(), sizeof(requests)) != 0) return false;
    const std::array<uint64_t, 4> fences{1, 2, 3, 5};
    const std::array<uint32_t, 4> masks{0, 1, 0, 2};
    for (size_t i = 0; i < receipts.size(); ++i) {
        const auto& receipt = receipts[i];
        if (receipt.fence != fences[i] || receipt.slot != input[i].slot || receipt.local_budget == 0 ||
            receipt.evicted_mask != masks[i] || receipt.restored != static_cast<uint32_t>(i == 3) ||
            receipt.placement != static_cast<uint32_t>(i == 2 ? VUMA_RESIDENCY_STAGED : VUMA_RESIDENCY_LOCAL)) return false;
    }
    return true;
}

int wmain(int argc, wchar_t** argv) {
    if (argc < 5 || argc > 9) return 1;
    const auto dll = LoadLibraryW(argv[1]);
    if (!dll) return 2;
    const auto version = load<decltype(&vuma_adapter_abi_version)>(dll, "vuma_adapter_abi_version");
    const auto transform = load<decltype(&vuma_adapter_transform)>(dll, "vuma_adapter_transform");
    if (!version || !transform || version() != 1) return 3;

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
    if (argc >= 6 && std::wstring_view(argv[5]) != L"-") {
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
    if (argc >= 7) {
        if (!verify_queue(dll, argv[6], shader.data(), static_cast<size_t>(shader_size - 1), mode, false))
            return 11;
        std::puts("C ABI queue verified three batches, cumulative fences, and stale handle rejection");
    }
    if (argc >= 8 && std::wstring_view(argv[7]) != L"-") {
        if (!verify_queue(dll, argv[7], shader.data(), static_cast<size_t>(shader_size - 1), mode, true))
            return 12;
        std::puts("C ABI queue recovered after a failed receipt without changing caller outputs");
    }
    if (argc == 9) {
        if (!verify_residency(dll, argv[8], mode)) return 13;
        std::puts("C ABI residency verified four requests and unchanged data on failure");
    }
    FreeLibrary(dll);
    std::printf("abi=1 bytes_verified=%zu fallback=verified invalid_length=verified debug_required=%d\n",
                input.size(), mode == VUMA_D3D12_REQUIRE_DEBUG);
    return 0;
}
