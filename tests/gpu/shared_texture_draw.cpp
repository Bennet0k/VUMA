// SPDX-License-Identifier: MPL-2.0

#include "../../crates/vuma-d3d12/native/direct_batch.hpp"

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

int wmain(int argc, wchar_t** argv) {
    try {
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
            shape.Format != DXGI_FORMAT_R8G8B8A8_UNORM ||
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
