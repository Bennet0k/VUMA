// SPDX-License-Identifier: MPL-2.0
#include "vuma_adapter.h"

/* Runtime-owned glue. This example does not create a device, queue, pipeline,
 * or GPU buffers. Resolve run from the same DLL whose ABI you checked. */

typedef uint32_t (*live_export)(const vuma_shared_shader_session *,
                                vuma_shared_next_slot, vuma_shared_shader_use,
                                uintptr_t);

typedef struct runtime_hooks {
    uintptr_t context;
    vuma_shared_next_slot take_next;
    /* Return zero only after completing GPU use, transitioning the resource
     * to COMMON, signaling the consumer fence, and releasing every import. */
    vuma_shared_shader_use dispatch_and_retire;
} runtime_hooks;

typedef struct bridge_result {
    uint32_t status;
    size_t consumer_successes;
    /* A failing consumer may have submitted GPU work. Its request must not
     * be retried on the old resource without independent completion evidence. */
    int consumer_failed;
} bridge_result;

typedef struct bridge_context {
    runtime_hooks hooks;
    bridge_result result;
} bridge_context;

static uint32_t bridge_next(uintptr_t opaque) {
    bridge_context *bridge = (bridge_context *)opaque;
    return bridge->hooks.take_next(bridge->hooks.context);
}

static uint32_t bridge_use(uintptr_t opaque, uint32_t slot, uint64_t ready) {
    bridge_context *bridge = (bridge_context *)opaque;
    uint32_t code = bridge->hooks.dispatch_and_retire(bridge->hooks.context, slot, ready);
    if (code != 0) {
        bridge->result.consumer_failed = 1;
    } else {
        ++bridge->result.consumer_successes;
    }
    return code;
}

bridge_result vuma_example_run_live_session(live_export run,
                                           const vuma_shared_shader_session *session,
                                           runtime_hooks hooks) {
    bridge_context bridge = { hooks, { VUMA_INVALID_ARGUMENT, 0, 0 } };
    if (run == NULL || session == NULL ||
        hooks.take_next == NULL || hooks.dispatch_and_retire == NULL) {
        return bridge.result;
    }
    /* The export is synchronous; this stack context outlives both callbacks.
     * Keep the DLL, session descriptors, and names alive until it returns. */
    bridge.result.status = run(session, bridge_next, bridge_use, (uintptr_t)&bridge);
    return bridge.result;
}
