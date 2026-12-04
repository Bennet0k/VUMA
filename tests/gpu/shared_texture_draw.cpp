// SPDX-License-Identifier: MPL-2.0

#include "../../crates/vuma-d3d12/native/direct_batch.hpp"
#include <string_view>
#include <fcntl.h>
#include <io.h>

template <class T>
static ComPtr<T> import_texture_object(ID3D12Device* device, const wchar_t* name) {
    HANDLE handle = nullptr;
    check(device->OpenSharedHandleByName(name, GENERIC_ALL, &handle), "Open graphics client handle");
    ComPtr<T> result;
    const auto status = device->OpenSharedHandle(handle, IID_PPV_ARGS(&result));
    CloseHandle(handle);
    check(status, "Import graphics client object");
    return result;
}

static std::vector<char> load_shader(const wchar_t* path) {
    std::ifstream input(std::filesystem::path(path), std::ios::binary);
    if (!input) throw std::runtime_error("Open graphics shader");
    std::vector<char> code((std::istreambuf_iterator<char>(input)), std::istreambuf_iterator<char>());
    if (code.empty()) throw std::runtime_error("Empty graphics shader");
    return code;
}

static void copy_to_swap_chain(const Hardware& hardware, wchar_t** names, bool verify_present) {
    auto* device = hardware.device.Get();
    const auto texture = import_texture_object<ID3D12Resource>(device, names[0]);
    const auto producer = import_texture_object<ID3D12Fence>(device, names[1]);
    const auto consumer = import_texture_object<ID3D12Fence>(device, names[2]);
    if (producer->GetCompletedValue() != 2 || consumer->GetCompletedValue() != 1)
        throw std::runtime_error("Unexpected presenter fence");
    const auto shape = texture->GetDesc();
    if (shape.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D ||
        shape.Format != DXGI_FORMAT_R8G8B8A8_UNORM ||
        !shape.Width || !shape.Height || shape.Width > 256 || shape.Height > 256 ||
        shape.DepthOrArraySize != 1 || shape.MipLevels != 1 || shape.SampleDesc.Count != 1)
        throw std::runtime_error("Unsupported presenter texture");
    DirectBatch queue(device);
    ComPtr<IDXGIFactory4> factory;
    check(CreateDXGIFactory1(IID_PPV_ARGS(&factory)), "Create presenter factory");
    DXGI_SWAP_CHAIN_DESC1 chain_desc{};
    chain_desc.Width = static_cast<UINT>(shape.Width);
    chain_desc.Height = shape.Height;
    chain_desc.Format = shape.Format;
    chain_desc.SampleDesc.Count = 1;
    chain_desc.BufferCount = 2;
    chain_desc.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    chain_desc.Scaling = DXGI_SCALING_STRETCH;
    chain_desc.SwapEffect = DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL;
    chain_desc.AlphaMode = DXGI_ALPHA_MODE_IGNORE;
    ComPtr<IDXGISwapChain1> created;
    check(factory->CreateSwapChainForComposition(queue.command_queue(), &chain_desc,
                                                 nullptr, &created), "Create composition swap chain");
    ComPtr<IDXGISwapChain3> chain;
    check(created.As(&chain), "Query presenter swap chain");
    const auto index = chain->GetCurrentBackBufferIndex();
    UINT before = 0, after = 0;
    check(chain->GetLastPresentCount(&before), "Read initial present count");
    ComPtr<ID3D12Resource> destination;
    check(chain->GetBuffer(index, IID_PPV_ARGS(&destination)), "Open presenter back buffer");
    const auto back_buffer = destination->GetDesc();
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT footprint{};
    UINT rows = 0;
    UINT64 row_bytes = 0, staging_size = 0;
    device->GetCopyableFootprints(&back_buffer, 0, 1, 0, &footprint, &rows, &row_bytes, &staging_size);
    if (rows != shape.Height || row_bytes != shape.Width * 4 || !staging_size ||
        staging_size == UINT64_MAX || footprint.Offset != 0 ||
        UINT64{rows - 1} * footprint.Footprint.RowPitch + row_bytes > staging_size)
        throw std::runtime_error("Invalid swap-chain readback footprint");
    const auto staging = buffer(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
                                D3D12_RESOURCE_FLAG_NONE, staging_size);
    auto* list = queue.commands();
    transition(list, texture.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
    transition(list, destination.Get(), D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_COPY_DEST);
    list->CopyResource(destination.Get(), texture.Get());
    transition(list, destination.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE);
    D3D12_TEXTURE_COPY_LOCATION source{}, target{};
    source.pResource = destination.Get();
    source.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
    target.pResource = staging.Get();
    target.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
    target.PlacedFootprint = footprint;
    list->CopyTextureRegion(&target, 0, 0, 0, &source, nullptr);
    transition(list, destination.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_PRESENT);
    transition(list, texture.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
    queue.finish();

    if (verify_present) {
        const DXGI_PRESENT_PARAMETERS parameters{};
        const auto present = chain->Present1(0, 0, &parameters);
        check(present, "Submit composition swap-chain present");
        check(chain->GetLastPresentCount(&after), "Read present count");
        if (present != S_OK || after != before + 1 || chain->GetCurrentBackBufferIndex() == index)
            throw std::runtime_error("DXGI did not advance the composition swap chain");
    }
    if (hardware.debug_layer) validate_debug_messages(device);
    const D3D12_RANGE span{0, staging_size}, empty{0, 0};
    void* mapped = nullptr;
    check(staging->Map(0, &span, &mapped), "Map DXGI back buffer copy");
    bool sent = std::printf("swap_chain_copy=1 present=%u debug=%u\n",
                            unsigned(verify_present), unsigned(hardware.debug_layer)) >= 0;
    for (UINT row = 0; sent && row < rows; ++row) {
        const auto* start = static_cast<const unsigned char*>(mapped) + size_t{row} * footprint.Footprint.RowPitch;
        sent = std::fwrite(start, 1, static_cast<size_t>(row_bytes), stdout) == row_bytes;
    }
    staging->Unmap(0, &empty);
    if (!sent) throw std::runtime_error("Report DXGI back buffer copy");
    check(consumer->Signal(2), "Signal swap-chain consumer completion");
    if (std::fflush(stdout) != 0) throw std::runtime_error("Flush DXGI back buffer reply");
}

int wmain(int argc, wchar_t** argv) {
    try {
        const std::wstring_view command = argc > 1 ? argv[1] : L"";
        if (argc == 5 && (command == L"--copy-frame" || command == L"--present")) {
            if (_setmode(_fileno(stdout), _O_BINARY) < 0)
                throw std::runtime_error("Set swap-chain reply stream binary");
            copy_to_swap_chain(select_hardware(), argv + 2, command == L"--present");
            return 0;
        }
        if (argc != 6) throw std::runtime_error("Expected shared texture, fences, and two shaders");
        const auto hardware = select_hardware();
        auto* device = hardware.device.Get();
        const auto texture = import_texture_object<ID3D12Resource>(device, argv[1]);
        const auto producer = import_texture_object<ID3D12Fence>(device, argv[2]);
        const auto consumer = import_texture_object<ID3D12Fence>(device, argv[3]);
        if (producer->GetCompletedValue() != 1 || consumer->GetCompletedValue() != 0)
            throw std::runtime_error("Unexpected graphics client fence");
        const auto shape = texture->GetDesc();
        if (shape.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D ||
            (shape.Format != DXGI_FORMAT_R8G8B8A8_UNORM &&
             shape.Format != DXGI_FORMAT_R32G32B32A32_FLOAT) ||
            !(shape.Flags & D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET) ||
            shape.Width < 18 || shape.Height < 8)
            throw std::runtime_error("Unsupported graphics client target");

        D3D12_ROOT_SIGNATURE_DESC root_desc{};
        ComPtr<ID3DBlob> serialized;
        check(D3D12SerializeRootSignature(&root_desc, D3D_ROOT_SIGNATURE_VERSION_1,
                                         &serialized, nullptr), "Serialize graphics root signature");
        ComPtr<ID3D12RootSignature> root;
        check(device->CreateRootSignature(0, serialized->GetBufferPointer(), serialized->GetBufferSize(),
                                          IID_PPV_ARGS(&root)), "Create graphics root signature");
        const auto vs = load_shader(argv[4]);
        const auto ps = load_shader(argv[5]);
        D3D12_GRAPHICS_PIPELINE_STATE_DESC pipeline_desc{};
        pipeline_desc.pRootSignature = root.Get();
        pipeline_desc.VS = {vs.data(), vs.size()};
        pipeline_desc.PS = {ps.data(), ps.size()};
        auto& blend = pipeline_desc.BlendState.RenderTarget[0];
        blend.SrcBlend = blend.SrcBlendAlpha = D3D12_BLEND_ONE;
        blend.DestBlend = blend.DestBlendAlpha = D3D12_BLEND_ZERO;
        blend.BlendOp = blend.BlendOpAlpha = D3D12_BLEND_OP_ADD;
        blend.LogicOp = D3D12_LOGIC_OP_NOOP;
        blend.RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL;
        pipeline_desc.SampleMask = UINT_MAX;
        pipeline_desc.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID;
        pipeline_desc.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
        pipeline_desc.RasterizerState.DepthClipEnable = TRUE;
        pipeline_desc.DepthStencilState.DepthFunc = D3D12_COMPARISON_FUNC_ALWAYS;
        pipeline_desc.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
        pipeline_desc.NumRenderTargets = 1;
        pipeline_desc.RTVFormats[0] = shape.Format;
        pipeline_desc.SampleDesc.Count = 1;
        ComPtr<ID3D12PipelineState> pipeline;
        check(device->CreateGraphicsPipelineState(&pipeline_desc, IID_PPV_ARGS(&pipeline)),
              "Create shared texture graphics pipeline");

        D3D12_DESCRIPTOR_HEAP_DESC views{};
        views.Type = D3D12_DESCRIPTOR_HEAP_TYPE_RTV;
        views.NumDescriptors = 1;
        ComPtr<ID3D12DescriptorHeap> heap;
        check(device->CreateDescriptorHeap(&views, IID_PPV_ARGS(&heap)), "Create graphics client RTV heap");
        const auto view = heap->GetCPUDescriptorHandleForHeapStart();
        device->CreateRenderTargetView(texture.Get(), nullptr, view);
        DirectBatch queue(device);
        auto* list = queue.commands();
        const D3D12_VIEWPORT viewport{0, 0, float(shape.Width), float(shape.Height), 0, 1};
        const D3D12_RECT region{7, 3, 18, 8};
        list->SetPipelineState(pipeline.Get());
        list->SetGraphicsRootSignature(root.Get());
        list->RSSetViewports(1, &viewport);
        list->RSSetScissorRects(1, &region);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        transition(list, texture.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_RENDER_TARGET);
        list->OMSetRenderTargets(1, &view, FALSE, nullptr);
        list->DrawInstanced(3, 1, 0, 0);
        transition(list, texture.Get(), D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COMMON);
        queue.finish();
        if (hardware.debug_layer) validate_debug_messages(device);
        check(consumer->Signal(1), "Signal graphics client completion");
        std::printf("draw=1 debug=%u", unsigned(hardware.debug_layer));
        return 0;
    } catch (const std::exception& error) {
        std::fprintf(stderr, "%s\n", error.what());
        return 1;
    }
}
