// SPDX-License-Identifier: MPL-2.0

#pragma once

#include "compute.hpp"

struct Budget {
    DXGI_QUERY_VIDEO_MEMORY_INFO local{};
    DXGI_QUERY_VIDEO_MEMORY_INFO non_local{};
};

static Budget query(IDXGIAdapter3* adapter) {
    Budget info{};
    check(adapter->QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &info.local), "Query local budget");
    check(adapter->QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &info.non_local), "Query non-local budget");
    return info;
}

static void print_budget(const Budget& info) {
    if (std::printf("%llu %llu %llu %llu\n", info.local.Budget, info.local.CurrentUsage,
                    info.non_local.Budget, info.non_local.CurrentUsage) < 0)
        throw std::runtime_error("Cannot report DXGI budget");
}

static constexpr UINT64 AllocationBytes = 65536;
static constexpr UINT64 Headroom = 16 * 1024 * 1024;

static bool local_has_space(const Budget& budget, UINT64 demand) {
    if (budget.local.CurrentUsage > budget.local.Budget) return false;
    const auto remaining = budget.local.Budget - budget.local.CurrentUsage;
    return remaining >= Headroom && remaining - Headroom >= demand;
}

class BudgetObserver {
public:
    explicit BudgetObserver(IDXGIAdapter3* adapter) : adapter(adapter) {
        if (!event.value) throw std::runtime_error("Create budget event failed");
        check(adapter->RegisterVideoMemoryBudgetChangeNotificationEvent(event.value, &cookie),
              "Register DXGI budget notification");
    }

    BudgetObserver(const BudgetObserver&) = delete;
    BudgetObserver& operator=(const BudgetObserver&) = delete;

    ~BudgetObserver() {
        adapter->UnregisterVideoMemoryBudgetChangeNotification(cookie);
    }

    const char* wait(DWORD milliseconds) const {
        switch (WaitForSingleObject(event.value, milliseconds)) {
        case WAIT_OBJECT_0: return "notification";
        case WAIT_TIMEOUT: return "timeout";
        default: throw std::runtime_error("DXGI budget event wait failed");
        }
    }

private:
    ComPtr<IDXGIAdapter3> adapter;
    Handle event;
    DWORD cookie{};
};
