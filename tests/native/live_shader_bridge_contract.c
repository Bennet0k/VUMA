// SPDX-License-Identifier: MPL-2.0
/* CPU-only contract fixture. This deliberately does not load a VUMA DLL or
 * emulate GPU state. Include the standalone example to test its public glue
 * without adding an API or a link-time dependency to the production runtime. */
#include "../../examples/native/live_shader_bridge.c"
#include <stdio.h>

#define REQUIRE(condition) do { \
    if (!(condition)) { \
        fprintf(stderr, "line %d: %s\n", __LINE__, #condition); \
        return 1; \
    } \
} while (0)

typedef struct fake_runtime {
    size_t jobs;
    size_t requested;
    size_t attempted;
    size_t failed_attempt;
    uint32_t slots[2];
    uint64_t ready_values[2];
} fake_runtime;

static uint32_t take_next(uintptr_t opaque) {
    fake_runtime *runtime = (fake_runtime *)opaque;
    size_t request = runtime->requested++;
    return request < runtime->jobs ? (uint32_t)request : UINT32_MAX;
}

static uint32_t consume(uintptr_t opaque, uint32_t slot, uint64_t ready) {
    fake_runtime *runtime = (fake_runtime *)opaque;
    size_t index = runtime->attempted++;
    if (index >= 2) return 1;
    runtime->slots[index] = slot;
    runtime->ready_values[index] = ready;
    return index + 1 == runtime->failed_attempt ? 1u : 0u;
}

typedef enum fake_exit {
    FinishNormally,
    DenySecondSlot,
    FailDuringFinalRetirement
} fake_exit;

static uint32_t simulate(const vuma_shared_shader_session *session,
                         vuma_shared_next_slot next, vuma_shared_shader_use use,
                         uintptr_t context, fake_exit scenario) {
    for (;;) {
        uint32_t slot = next(context);
        if (slot == UINT32_MAX) break;
        if (slot >= session->buffer_count) return VUMA_INVALID_ARGUMENT;
        if (scenario == DenySecondSlot && slot == 1) return VUMA_BUDGET_DENIED;
        if (use(context, slot, UINT64_C(41) + slot) != 0) return VUMA_CALLBACK_ERROR;
    }
    return scenario == FailDuringFinalRetirement ? VUMA_HARDWARE_ERROR : VUMA_OK;
}

static uint32_t normal(const vuma_shared_shader_session *s, vuma_shared_next_slot n,
                       vuma_shared_shader_use u, uintptr_t c) {
    return simulate(s, n, u, c, FinishNormally);
}

static uint32_t denied(const vuma_shared_shader_session *s, vuma_shared_next_slot n,
                       vuma_shared_shader_use u, uintptr_t c) {
    return simulate(s, n, u, c, DenySecondSlot);
}

static uint32_t late_failure(const vuma_shared_shader_session *s, vuma_shared_next_slot n,
                             vuma_shared_shader_use u, uintptr_t c) {
    return simulate(s, n, u, c, FailDuringFinalRetirement);
}

static int check_case(live_export run, size_t jobs, size_t failed_attempt,
                      uint32_t status, size_t requests, size_t attempts,
                      size_t successes, int consumer_failed) {
    fake_runtime runtime = { jobs, 0, 0, failed_attempt, {0, 0}, {0, 0} };
    const vuma_shared_shader_buffer descriptors[2] = {0};
    vuma_shared_shader_session session = { {NULL, 0}, descriptors, 2, 0 };
    runtime_hooks hooks = { (uintptr_t)&runtime, take_next, consume };
    bridge_result result = vuma_example_run_live_session(run, &session, hooks);
    REQUIRE(result.status == status);
    REQUIRE(result.consumer_successes == successes);
    REQUIRE(result.consumer_failed == consumer_failed);
    REQUIRE(runtime.requested == requests);
    REQUIRE(runtime.attempted == attempts);
    for (size_t i = 0; i < attempts; ++i) {
        REQUIRE(runtime.slots[i] == i);
        REQUIRE(runtime.ready_values[i] == UINT64_C(41) + i);
    }
    return 0;
}

int main(void) {
    REQUIRE(check_case(NULL, 2, 0, VUMA_INVALID_ARGUMENT, 0, 0, 0, 0) == 0);
    REQUIRE(check_case(normal, 0, 0, VUMA_OK, 1, 0, 0, 0) == 0);
    REQUIRE(check_case(normal, 2, 0, VUMA_OK, 3, 2, 2, 0) == 0);
    REQUIRE(check_case(denied, 2, 0, VUMA_BUDGET_DENIED, 2, 1, 1, 0) == 0);
    REQUIRE(check_case(normal, 2, 2, VUMA_CALLBACK_ERROR, 2, 2, 1, 1) == 0);
    REQUIRE(check_case(late_failure, 2, 0, VUMA_HARDWARE_ERROR, 3, 2, 2, 0) == 0);
    return 0;
}
