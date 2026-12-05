// SPDX-License-Identifier: MPL-2.0

#pragma once

#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d12.h>
#include <d3d12sdklayers.h>
#include <dxgi1_4.h>
#include <wrl/client.h>
#include <array>
#include <cstddef>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <cstdio>
#include <memory>
#include <optional>
#include <fstream>
#include <iterator>
#include <stdexcept>
#include <vector>

using Microsoft::WRL::ComPtr;
static constexpr UINT Payload = 4096;

static void check(HRESULT result, const char* operation) {
    if (FAILED(result)) {
        std::fprintf(stderr, "%s failed (0x%08lX)\n", operation, static_cast<unsigned long>(result));
        throw std::runtime_error(operation);
    }
}

struct Handle {
    HANDLE value = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    ~Handle() { if (value) CloseHandle(value); }
};

static D3D12_RESOURCE_DESC buffer_desc(UINT64 width, D3D12_RESOURCE_FLAGS flags) {
    D3D12_RESOURCE_DESC desc{};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    desc.Width = width;
    desc.Height = 1;
    desc.DepthOrArraySize = 1;
    desc.MipLevels = 1;
    desc.SampleDesc.Count = 1;
    desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    desc.Flags = flags;
    return desc;
}

static ComPtr<ID3D12Resource> buffer(ID3D12Device* device, D3D12_HEAP_TYPE type,
                                    D3D12_RESOURCE_STATES state, D3D12_RESOURCE_FLAGS flags,
                                    UINT64 width = Payload) {
    D3D12_HEAP_PROPERTIES heap{};
    heap.Type = type;
    heap.CreationNodeMask = heap.VisibleNodeMask = 1;
    const auto desc = buffer_desc(width, flags);
    ComPtr<ID3D12Resource> result;
    check(device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, nullptr,
                                           IID_PPV_ARGS(&result)), "CreateCommittedResource");
    return result;
}

static void transition(ID3D12GraphicsCommandList* list, ID3D12Resource* resource,
                       D3D12_RESOURCE_STATES before, D3D12_RESOURCE_STATES after) {
    D3D12_RESOURCE_BARRIER barrier{};
    barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    barrier.Transition = {resource, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, before, after};
    list->ResourceBarrier(1, &barrier);
}

static void validate_debug_messages(ID3D12Device* device) {
    ComPtr<ID3D12InfoQueue> info;
    check(device->QueryInterface(IID_PPV_ARGS(&info)), "QueryInterface(ID3D12InfoQueue)");
    for (UINT64 index = 0; index < info->GetNumStoredMessages(); ++index) {
        SIZE_T size = 0;
        check(info->GetMessage(index, nullptr, &size), "GetMessage(size)");
        auto storage = std::make_unique<std::byte[]>(size);
        auto* message = reinterpret_cast<D3D12_MESSAGE*>(storage.get());
        check(info->GetMessage(index, message, &size), "GetMessage");
        if (message->Severity <= D3D12_MESSAGE_SEVERITY_WARNING) {
            std::fprintf(stderr, "D3D12 validation message: %s\n", message->pDescription);
            throw std::runtime_error("D3D12 debug validation failed");
        }
    }
}

using Bytes = std::array<unsigned char, Payload>;

struct ComputeResult {
    Bytes output{};
    DXGI_ADAPTER_DESC1 adapter{};
    bool debug_layer{};
    int tiled_resources{};
    bool uma{};
    bool coherent_uma{};
    int gpu_upload_heap{};
    UINT64 completed_fence{};
    unsigned uploads{};
    unsigned upload_bytes{};
    unsigned readbacks{};
    unsigned readback_bytes{};
    unsigned dispatches{};
};

[[noreturn]] static void abort_submission(const char* failure) {
    // Keep resources and event handles alive if the queue might still use them.
    // These executables own one flight each. Terminating the process hands GPU
    // resource teardown to Windows without unwinding the pending submission.
    std::fprintf(stderr, "%s\n", failure);
    std::fflush(stderr);
    TerminateProcess(GetCurrentProcess(), 2);
    std::abort();
}

struct Hardware {
    ComPtr<ID3D12Device> device;
    ComPtr<IDXGIAdapter1> dxgi;
    DXGI_ADAPTER_DESC1 adapter;
    bool debug_layer;
};

struct AdapterInfo {
    UINT index;
    ComPtr<IDXGIAdapter1> adapter;
    DXGI_ADAPTER_DESC1 desc;
};

static std::vector<AdapterInfo> physical_adapters(IDXGIFactory4* factory) {
    std::vector<AdapterInfo> adapters;
    for (UINT index = 0; ; ++index) {
        AdapterInfo info{index, nullptr, {}};
        const HRESULT result = factory->EnumAdapters1(index, &info.adapter);
        if (result == DXGI_ERROR_NOT_FOUND) return adapters;
        check(result, "EnumAdapters1");
        check(info.adapter->GetDesc1(&info.desc), "GetDesc1");
        if (!(info.desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE)) adapters.push_back(std::move(info));
    }
}

static std::optional<UINT> requested_adapter() {
    wchar_t text[6]{};
    SetLastError(ERROR_SUCCESS);
    const auto length = GetEnvironmentVariableW(L"VUMA_D3D12_ADAPTER_INDEX", text, 6);
    if (!length && GetLastError() == ERROR_ENVVAR_NOT_FOUND) return std::nullopt;
    if (!length || length > 5) throw std::runtime_error("Invalid VUMA_D3D12_ADAPTER_INDEX");
    UINT index = 0;
    for (DWORD i = 0; i < length; ++i) {
        if (text[i] < L'0' || text[i] > L'9') throw std::runtime_error("Invalid VUMA_D3D12_ADAPTER_INDEX");
        index = 10 * index + UINT(text[i] - L'0');
    }
    if (index > 65535) throw std::runtime_error("Invalid VUMA_D3D12_ADAPTER_INDEX");
    return index;
}

static std::optional<UINT64> requested_adapter_luid() {
    constexpr DWORD digits = 16;
    wchar_t text[digits + 1]{};
    SetLastError(ERROR_SUCCESS);
    const auto length = GetEnvironmentVariableW(L"VUMA_D3D12_ADAPTER_LUID", text, digits + 1);
    if (!length && GetLastError() == ERROR_ENVVAR_NOT_FOUND) return std::nullopt;
    if (length != digits) throw std::runtime_error("Invalid VUMA_D3D12_ADAPTER_LUID");
    UINT64 luid = 0;
    for (DWORD i = 0; i < digits; ++i) {
        const wchar_t digit = text[i];
        unsigned value;
        if (digit >= L'0' && digit <= L'9') value = unsigned(digit - L'0');
        else if (digit >= L'a' && digit <= L'f') value = unsigned(digit - L'a') + 10;
        else if (digit >= L'A' && digit <= L'F') value = unsigned(digit - L'A') + 10;
        else throw std::runtime_error("Invalid VUMA_D3D12_ADAPTER_LUID");
        luid = (luid << 4) | value;
    }
    return luid;
}

static UINT64 adapter_luid_bits(LUID luid) {
    return (UINT64(static_cast<UINT32>(luid.HighPart)) << 32) | luid.LowPart;
}

static Hardware select_hardware(bool warp = false) {
    ComPtr<ID3D12Debug> debug;
    if (SUCCEEDED(D3D12GetDebugInterface(IID_PPV_ARGS(&debug)))) {
        debug->EnableDebugLayer();
    }

    ComPtr<IDXGIFactory4> factory;
    check(CreateDXGIFactory1(IID_PPV_ARGS(&factory)), "CreateDXGIFactory1");
    ComPtr<ID3D12Device> device;
    ComPtr<IDXGIAdapter1> selected_adapter;
    DXGI_ADAPTER_DESC1 selected{};
    if (warp) {
        check(factory->EnumWarpAdapter(IID_PPV_ARGS(&selected_adapter)), "EnumWarpAdapter");
        check(selected_adapter->GetDesc1(&selected), "Get WARP adapter description");
        if (!(selected.Flags & DXGI_ADAPTER_FLAG_SOFTWARE))
            throw std::runtime_error("Expected a software adapter");
        check(D3D12CreateDevice(selected_adapter.Get(), D3D_FEATURE_LEVEL_11_0, IID_PPV_ARGS(&device)),
              "Create WARP device");
        return {device, selected_adapter, selected, debug != nullptr};
    }
    const auto requested = requested_adapter();
    const auto luid = requested_adapter_luid();
    if (requested && luid)
        throw std::runtime_error("Set either VUMA_D3D12_ADAPTER_INDEX or VUMA_D3D12_ADAPTER_LUID");
    for (const auto& candidate : physical_adapters(factory.Get())) {
        if (requested && candidate.index != *requested) continue;
        if (luid && adapter_luid_bits(candidate.desc.AdapterLuid) != *luid) continue;
        if (SUCCEEDED(D3D12CreateDevice(candidate.adapter.Get(), D3D_FEATURE_LEVEL_11_0, IID_PPV_ARGS(&device))))
            return {device, candidate.adapter, candidate.desc, debug != nullptr};
    }
    throw std::runtime_error(requested || luid ? "Requested DXGI adapter is unavailable for D3D12" :
                                        "No hardware D3D12 adapter found");
}

struct WorkloadPipeline {
    ComPtr<ID3D12RootSignature> root;
    ComPtr<ID3D12PipelineState> pipeline;
};

static WorkloadPipeline workload_pipeline(ID3D12Device* device, const std::filesystem::path& shader_path) {
    std::ifstream shader_file(shader_path, std::ios::binary);
    std::vector<char> shader{std::istreambuf_iterator<char>(shader_file), {}};
    if (shader.empty()) throw std::runtime_error("Cannot read compiled shader");

    D3D12_ROOT_PARAMETER parameters[2]{};
    parameters[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV;
    parameters[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
    parameters[1].Constants.Num32BitValues = 1;
    D3D12_ROOT_SIGNATURE_DESC root_desc{};
    root_desc.NumParameters = 2;
    root_desc.pParameters = parameters;
    ComPtr<ID3DBlob> root_blob;
    check(D3D12SerializeRootSignature(&root_desc, D3D_ROOT_SIGNATURE_VERSION_1, &root_blob, nullptr), "SerializeRootSignature");
    ComPtr<ID3D12RootSignature> root;
    check(device->CreateRootSignature(0, root_blob->GetBufferPointer(), root_blob->GetBufferSize(), IID_PPV_ARGS(&root)), "CreateRootSignature");

    D3D12_COMPUTE_PIPELINE_STATE_DESC pipeline_desc{};
    pipeline_desc.pRootSignature = root.Get();
    pipeline_desc.CS = {shader.data(), shader.size()};
    ComPtr<ID3D12PipelineState> pipeline;
    check(device->CreateComputePipelineState(&pipeline_desc, IID_PPV_ARGS(&pipeline)), "CreateComputePipelineState");

    return {root, pipeline};
}

static void record_workload(ID3D12GraphicsCommandList* list, ID3D12Resource* data, ID3D12RootSignature* root,
                            UINT blocks = 1) {
    list->SetComputeRootSignature(root);
    list->SetComputeRootUnorderedAccessView(0, data->GetGPUVirtualAddress());
    list->SetComputeRoot32BitConstant(1, 0, 0);
    list->Dispatch(8, blocks, 1);

    D3D12_RESOURCE_BARRIER uav{};
    uav.Type = D3D12_RESOURCE_BARRIER_TYPE_UAV;
    uav.UAV.pResource = data;
    list->ResourceBarrier(1, &uav);
    list->SetComputeRoot32BitConstant(1, 1, 0);
    list->Dispatch(8, blocks, 1);
}

[[maybe_unused]] static ComputeResult run_compute(const std::filesystem::path& shader_path, const Bytes& input,
                                                 bool warp = false) {
    const auto hardware = select_hardware(warp);
    const auto& device = hardware.device;
    D3D12_FEATURE_DATA_D3D12_OPTIONS options{};
    check(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, &options, sizeof(options)), "OPTIONS");
    D3D12_FEATURE_DATA_ARCHITECTURE architecture{};
    check(device->CheckFeatureSupport(D3D12_FEATURE_ARCHITECTURE, &architecture, sizeof(architecture)), "ARCHITECTURE");
    D3D12_FEATURE_DATA_D3D12_OPTIONS16 options16{};
    const HRESULT upload_cap = device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS16, &options16, sizeof(options16));

    ComputeResult result{};
    result.adapter = hardware.adapter;
    result.debug_layer = hardware.debug_layer;
    result.tiled_resources = options.TiledResourcesTier;
    result.uma = architecture.UMA != FALSE;
    result.coherent_uma = architecture.CacheCoherentUMA != FALSE;
    result.gpu_upload_heap = FAILED(upload_cap) ? -1 : options16.GPUUploadHeapSupported != FALSE;

    const auto upload = buffer(device.Get(), D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_RESOURCE_FLAG_NONE);
    const auto data = buffer(device.Get(), D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
    const auto readback = buffer(device.Get(), D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE);

    void* mapped = nullptr;
    D3D12_RANGE empty{0, 0};
    D3D12_RANGE payload{0, Payload};
    check(upload->Map(0, &empty, &mapped), "Map upload");
    std::memcpy(mapped, input.data(), input.size());
    upload->Unmap(0, &payload);

    const auto program = workload_pipeline(device.Get(), shader_path);

    D3D12_COMMAND_QUEUE_DESC queue_desc{};
    queue_desc.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> list;
    ComPtr<ID3D12Fence> fence;
    check(device->CreateCommandQueue(&queue_desc, IID_PPV_ARGS(&queue)), "CreateCommandQueue");
    check(device->CreateCommandAllocator(queue_desc.Type, IID_PPV_ARGS(&allocator)), "CreateCommandAllocator");
    check(device->CreateCommandList(0, queue_desc.Type, allocator.Get(), program.pipeline.Get(), IID_PPV_ARGS(&list)), "CreateCommandList");
    check(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "CreateFence");
    Handle event;
    if (!event.value) throw std::runtime_error("CreateEvent failed");

    transition(list.Get(), data.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
    list->CopyBufferRegion(data.Get(), 0, upload.Get(), 0, Payload);
    ++result.uploads;
    result.upload_bytes += Payload;
    transition(list.Get(), data.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    record_workload(list.Get(), data.Get(), program.root.Get());
    result.dispatches = 2;
    transition(list.Get(), data.Get(), D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
    list->CopyBufferRegion(readback.Get(), 0, data.Get(), 0, Payload);
    ++result.readbacks;
    result.readback_bytes += Payload;

    check(list->Close(), "Close command list");
    check(fence->SetEventOnCompletion(1, event.value), "SetEventOnCompletion");
    ID3D12CommandList* lists[]{list.Get()};
    queue->ExecuteCommandLists(1, lists);
#ifdef VUMA_TEST_UNSIGNALED_FENCE
    // This test-only executable submits real work but never signals completion.
    if (WaitForSingleObject(event.value, 25) == WAIT_TIMEOUT)
        abort_submission("D3D12 fence timed out; terminating isolated worker");
    abort_submission("unsignaled fence did not time out");
#else
    if (FAILED(queue->Signal(fence.Get(), 1)))
        abort_submission("Signal fence failed after GPU submission");
    if (WaitForSingleObject(event.value, 30000) != WAIT_OBJECT_0)
        abort_submission("D3D12 fence wait failed or timed out; terminating isolated worker");

    const UINT64 completed = fence->GetCompletedValue();
    if (completed != 1 || FAILED(device->GetDeviceRemovedReason()))
        abort_submission("D3D12 fence did not confirm successful GPU completion");

    check(readback->Map(0, &payload, &mapped), "Map readback");
    std::memcpy(result.output.data(), mapped, result.output.size());
    readback->Unmap(0, &empty);
    if (hardware.debug_layer) validate_debug_messages(device.Get());
    result.completed_fence = completed;
    return result;
#endif
}
