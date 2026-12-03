// SPDX-License-Identifier: MPL-2.0

#pragma once

#include "compute.hpp"

class DirectBatch {
public:
    explicit DirectBatch(ID3D12Device* device, DWORD timeout_ms = 15000)
        : device(device), timeout_ms(timeout_ms) {
        D3D12_COMMAND_QUEUE_DESC desc{};
        desc.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        check(device->CreateCommandQueue(&desc, IID_PPV_ARGS(&queue)), "Create direct queue");
        check(device->CreateCommandAllocator(desc.Type, IID_PPV_ARGS(&allocator)), "Create allocator");
        check(device->CreateCommandList(0, desc.Type, allocator.Get(), nullptr,
                                        IID_PPV_ARGS(&list)), "Create direct list");
        check(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "Create direct fence");
        if (!event.value) throw std::runtime_error("CreateEvent failed");
    }

    ID3D12GraphicsCommandList* commands() const { return list.Get(); }
    UINT64 last_fence() const { return completed; }
    ID3D12CommandQueue* command_queue() const { return queue.Get(); }

    void reopen() {
        check(allocator->Reset(), "Reset completed allocator");
        check(list->Reset(allocator.Get(), nullptr), "Reset completed direct list");
    }

    void finish() {
        const auto target = completed + 1;
        check(list->Close(), "Close direct list");
        check(fence->SetEventOnCompletion(target, event.value), "Register direct fence");
        ID3D12CommandList* submission[]{list.Get()};
        queue->ExecuteCommandLists(1, submission);
        if (FAILED(queue->Signal(fence.Get(), target)) ||
            WaitForSingleObject(event.value, timeout_ms) != WAIT_OBJECT_0 ||
            fence->GetCompletedValue() != target || FAILED(device->GetDeviceRemovedReason()))
            abort_submission("Direct batch fence did not confirm completion");
        completed = target;
    }

private:
    ComPtr<ID3D12Device> device;
    DWORD timeout_ms;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> list;
    ComPtr<ID3D12Fence> fence;
    Handle event;
    UINT64 completed = 0;
};
