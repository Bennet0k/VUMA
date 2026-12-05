// SPDX-License-Identifier: MPL-2.0

#ifndef VUMA_ADAPTER_H
#define VUMA_ADAPTER_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

enum {
    VUMA_OK = 0,
    VUMA_INVALID_ARGUMENT = 1,
    VUMA_MEMORY_ERROR = 2,
    VUMA_HARDWARE_ERROR = 3,
    VUMA_VERIFY_ERROR = 4,
    VUMA_INTERNAL_ERROR = 5,
    VUMA_BUSY = 6,
    VUMA_BUDGET_DENIED = 7,
    VUMA_CALLBACK_ERROR = 8,
    VUMA_UNSUPPORTED = 9,
    VUMA_REFERENCE = 0,
    VUMA_D3D12 = 1,
    VUMA_D3D12_REQUIRE_DEBUG = 2,
    VUMA_BUFFER_BYTES = 4096,
    VUMA_QUEUE_BATCH_BYTES = 8192,
    VUMA_RESIDENCY_MAX_REQUESTS = 32,
    VUMA_RESIDENCY_STAGED = 0,
    VUMA_RESIDENCY_LOCAL = 1
};

uint32_t vuma_adapter_abi_version(void);

/* Pass an initialized, writable buffer of exactly VUMA_BUFFER_BYTES.
 * VUMA_D3D12 and VUMA_D3D12_REQUIRE_DEBUG accept two UTF-8 paths, each 1 to 32768 bytes without
 * embedded NUL. The latter requires debug validation. Reference ignores the paths. Keep all ranges alive and prevent concurrent writes during
 * the call. A nonzero result leaves the caller's buffer unchanged. */
uint32_t vuma_adapter_transform(uint8_t* buffer, size_t length, uint32_t mode,
                                const uint8_t* worker, size_t worker_length,
                                const uint8_t* shader, size_t shader_length);

typedef struct vuma_queue_receipt {
    uint64_t generation;
    uint64_t copy_fence;
    uint64_t compute_fence;
} vuma_queue_receipt;

/* Open a D3D12 queue using the same UTF-8 path rules as the synchronous adapter.
 * A successful call writes an opaque handle. Close it before unloading the DLL. */
uint32_t vuma_adapter_queue_open(uint32_t mode, const uint8_t* worker, size_t worker_length,
                                const uint8_t* shader, size_t shader_length, uint64_t* handle);

/* Pass two consecutive VUMA_BUFFER_BYTES buffers and disjoint, aligned receipt
 * storage. Keep both ranges alive and exclusively writable until this returns.
 * A nonzero result leaves both ranges unchanged. Fence values are scoped to
 * the handle and receipt generation. */
uint32_t vuma_adapter_queue_transform(uint64_t handle, uint8_t* batch, size_t length,
                                     vuma_queue_receipt* receipt);

/* A busy handle remains valid. Once retired, it stays invalid even if the
 * worker reports an error during shutdown. */
uint32_t vuma_adapter_queue_close(uint64_t handle);

typedef struct vuma_residency_request {
    uint64_t local_cap;
    uint32_t slot;
    uint32_t reserved;
    uint8_t bytes[VUMA_BUFFER_BYTES];
} vuma_residency_request;

typedef struct vuma_residency_receipt {
    uint64_t fence;
    uint64_t local_budget;
    uint64_t local_usage;
    uint32_t slot;
    uint32_t placement;
    uint32_t evicted_mask;
    uint32_t restored;
} vuma_residency_receipt;

/* Submit 1 to VUMA_RESIDENCY_MAX_REQUESTS requests for slots 0 and 1, with
 * reserved set to zero. Pass a residency worker path as UTF-8 and choose
 * VUMA_D3D12 or VUMA_D3D12_REQUIRE_DEBUG. Provide count aligned records for
 * both arrays. Keep all ranges live, disjoint, and free from concurrent
 * mutation. Request bytes are read-only. Receipts stay unchanged on failure.
 * Each receipt uses a session-local fence and a bit per evicted slot. */
uint32_t vuma_adapter_residency_pair(uint32_t mode, const uint8_t* worker, size_t worker_length,
                                    const vuma_residency_request* requests, size_t count,
                                    vuma_residency_receipt* receipts);

typedef struct vuma_shared_name {
    const uint8_t* bytes;
    size_t length;
} vuma_shared_name;

typedef struct vuma_shared_request {
    vuma_shared_name worker;
    vuma_shared_name resource;
    vuma_shared_name producer;
    vuma_shared_name consumer;
    const uint8_t* initial;
    size_t initial_length;
    uint64_t local_cap;
} vuma_shared_request;

typedef uint32_t (*vuma_shared_consumer)(uintptr_t context, uint64_t ready, uint64_t allocation_bytes);

/* Names are distinct UTF-8 strings. The initial data spans 4 KiB to 1 MiB.
 * Keep the inputs readable and immutable throughout the call. The callback
 * runs on a separate thread and must not unwind. Wait for the producer,
 * finish all GPU use, signal the consumer fence to ready, and release imported
 * references before returning. A nonzero callback result is reported as
 * VUMA_CALLBACK_ERROR. VUMA_OK requires confirmed retirement. */
uint32_t vuma_adapter_shared_allocate(uint32_t mode, const vuma_shared_request* request,
                                      vuma_shared_consumer consumer, uintptr_t context);

typedef struct vuma_shared_shader_buffer {
    vuma_shared_name resource;
    vuma_shared_name producer;
    vuma_shared_name consumer;
    const uint8_t* initial;
    size_t initial_length;
} vuma_shared_shader_buffer;

typedef struct vuma_shared_shader_session {
    vuma_shared_name worker;
    const vuma_shared_shader_buffer* buffers;
    size_t buffer_count;
    uint64_t local_cap;
} vuma_shared_shader_session;

typedef uint32_t (*vuma_shared_next_slot)(uintptr_t context);
typedef uint32_t (*vuma_shared_shader_use)(uintptr_t context, uint32_t slot, uint64_t ready);

/*
 * Use distinct resource and fence names across the entire descriptor array.
 * Invalid descriptors are rejected before either callback is invoked.
 * Both callbacks run on the calling thread. Return UINT32_MAX from next_slot
 * to finish. Return nonzero from use_buffer to abort. On success, finish GPU
 * use, transition to COMMON, signal the consumer fence and close imports.
 * Keep the request, its input ranges and callback context valid throughout.
 */
uint32_t vuma_adapter_shared_shader_live(const vuma_shared_shader_session* request,
                                        vuma_shared_next_slot next_slot,
                                        vuma_shared_shader_use use_buffer, uintptr_t context);

/* Process-local shared allocation budget. Close returns VUMA_BUSY while a
 * buffer holds the pool or an unconfirmed allocation remains charged. */
uint32_t vuma_adapter_shared_pool_open(uint64_t cap, uint64_t* handle);
/* Update the cap for new reservations. Existing allocations and charges
 * stay live. Admission resumes when enough capacity becomes available. */
uint32_t vuma_adapter_shared_pool_set_cap(uint64_t handle, uint64_t cap);
uint32_t vuma_adapter_shared_pool_used(uint64_t handle, uint64_t* bytes);
typedef struct vuma_shared_pool_budget_receipt {
    uint64_t cap;
    uint64_t used;
    uint64_t available;
} vuma_shared_pool_budget_receipt;
/* Read an advisory budget snapshot. The receipt is written on success. */
uint32_t vuma_adapter_shared_pool_budget(uint64_t handle, vuma_shared_pool_budget_receipt* receipt);
uint32_t vuma_adapter_shared_pool_close(uint64_t handle);
/* Persistent shader buffer. Finish GPU use, return to COMMON, signal the
 * consumer fence at ready and close imports before reuse or close.
 * VUMA_BUSY leaves the handle open for retry. Once retirement starts, close
 * consumes the handle even if retirement fails. Close all buffer handles
 * and finish all calls before unloading the adapter DLL. */
uint32_t vuma_adapter_shared_buffer_open(uint64_t pool, const vuma_shared_request* request,
                                         uint64_t* handle, uint64_t* ready);
uint32_t vuma_adapter_shared_buffer_reuse(uint64_t handle, uint64_t* ready);
uint32_t vuma_adapter_shared_buffer_close(uint64_t handle);

typedef struct vuma_placed_buffer {
    uint64_t offset;
    uint64_t width;
} vuma_placed_buffer;

typedef struct vuma_shared_heap_request {
    vuma_shared_name worker;
    vuma_shared_name heap;
    vuma_shared_name consumer;
    const vuma_placed_buffer* placements;
    size_t count;
    uint64_t local_cap;
} vuma_shared_heap_request;

/* Optional ABI 1 export. The callback receives fence value 1 and the heap size.
 * Sequence overlapping accesses, finish GPU work, release imports, and signal
 * the consumer fence to 1 before returning. Keep inputs and context live. */
uint32_t vuma_adapter_shared_heap_allocate(uint32_t mode, uint64_t pool,
    const vuma_shared_heap_request* request, vuma_shared_consumer consumer, uintptr_t context);

typedef struct vuma_placed_rgba8_texture {
    uint64_t offset;
    uint32_t width;
    uint32_t height;
} vuma_placed_rgba8_texture;

typedef struct vuma_shared_mixed_heap_request {
    vuma_shared_heap_request heap;
    const vuma_placed_rgba8_texture* textures;
    size_t texture_count;
} vuma_shared_mixed_heap_request;

/* Optional ABI 1 export for D3D12 Resource Heap Tier 2. Supply 1..64 buffers
 * and 1..64 single-mip, non-render-target RGBA8 textures. Use the same
 * callback and fence contract as vuma_adapter_shared_heap_allocate.
 * VUMA_UNSUPPORTED means the mixed heap was unavailable before publication. */
uint32_t vuma_adapter_shared_mixed_heap_allocate(uint32_t mode, uint64_t pool,
    const vuma_shared_mixed_heap_request* request, vuma_shared_consumer consumer, uintptr_t context);

/* Persistent heap. Before close, finish all GPU accesses, release imported
 * resources and heaps, and signal the consumer fence to 1. Close consumes the
 * handle even when retirement fails. Close all heaps before unloading the DLL. */
uint32_t vuma_adapter_shared_heap_open(uint64_t pool,
    const vuma_shared_heap_request* request, uint64_t* handle, uint64_t* bytes);
/* Persistent Tier 2 mixed heap. Use vuma_adapter_shared_heap_close for retirement.
 * The worker briefly waits for a pending final signal before reporting failure.
 * VUMA_UNSUPPORTED and VUMA_BUDGET_DENIED are pre-publication outcomes. */
uint32_t vuma_adapter_shared_mixed_heap_open(uint64_t pool,
    const vuma_shared_mixed_heap_request* request, uint64_t* handle, uint64_t* bytes);
/* VUMA assigns non-overlapping offsets. A texture-only request can set
 * heap.count to zero and heap.placements to NULL. A buffer-only request can
 * set texture_count to zero and textures to NULL. A request containing both
 * resource types requires Tier 2. Buffer widths range from 1 byte to
 * 64 MiB. Initialize input offset fields to zero.
 * The output array needs heap.count + texture_count entries. On success
 * the first entries correspond to buffers and the rest to textures, both in
 * input order. All output ranges must be disjoint from each other and inputs.
 * On failure outputs are unchanged. VUMA_UNSUPPORTED and VUMA_BUDGET_DENIED
 * are pre-publication outcomes. Retire with vuma_adapter_shared_heap_close. */
uint32_t vuma_adapter_shared_packed_mixed_heap_open(uint64_t pool,
    const vuma_shared_mixed_heap_request* request, uint64_t* handle, uint64_t* bytes,
    uint64_t* offsets, size_t offset_capacity);
uint32_t vuma_adapter_shared_heap_close(uint64_t handle);
/* VUMA_BUSY leaves a pending heap live for a later retry. A failed probe
 * does not consume the handle. If the fence confirms retirement, the normal
 * consuming close begins. Serialize retirement calls for the same handle
 * and use the worker paired with this adapter. */
uint32_t vuma_adapter_shared_heap_try_close(uint64_t handle);
/* Open a buffer heap whose offsets are assigned on demand. Set request count
 * to zero, placements to NULL, and bytes to a nonzero multiple of 64 KiB.
 * The full heap is charged to the pool. Offsets stay reserved until close.
 * Stop requesting offsets before signaling the consumer fence and close
 * with the same shared heap functions. A close racing an active placement
 * returns VUMA_BUSY and keeps the handle live. */
uint32_t vuma_adapter_shared_buffer_arena_open(uint64_t pool,
    const vuma_shared_heap_request* request, uint64_t bytes, uint64_t* handle);
uint32_t vuma_adapter_shared_buffer_arena_place(uint64_t handle, uint64_t width, uint64_t* offset);

typedef struct vuma_arena_buffer {
    uint64_t offset;
    uint64_t id;
} vuma_arena_buffer;

#define VUMA_BUFFER_ARENA_FINAL_FENCE (UINT64_MAX - UINT64_C(1))

/* Preserve the entire token. Queue each retirement signal after the buffer's
 * last GPU access and release its references before requesting release.
 * The consumer fence must increase monotonically. VUMA_BUSY leaves the
 * range reserved. Order aliasing accesses when reusing an old range.
 * Use VUMA_BUFFER_ARENA_FINAL_FENCE for whole-heap retirement only. */
uint32_t vuma_adapter_shared_buffer_arena_open_reusable(uint64_t pool,
    const vuma_shared_heap_request* request, uint64_t bytes, uint64_t* handle);
uint32_t vuma_adapter_shared_buffer_arena_place_tracked(uint64_t handle,
    uint64_t width, vuma_arena_buffer* buffer);
uint32_t vuma_adapter_shared_buffer_arena_release(uint64_t handle,
    vuma_arena_buffer buffer, uint64_t completed_at);
/* Reserve a signal value for a buffer. Repeat calls return the same value.
 * Queue assigned signals in increasing order and use the exact value to release. */
uint32_t vuma_adapter_shared_buffer_arena_reserve_fence(uint64_t handle,
    vuma_arena_buffer buffer, uint64_t* value);
/* Mark a token after releasing its resource references and queueing its
 * VUMA-assigned signal. Collect checks the fence once and reports how
 * many queued ranges were returned. Pending ranges are left reserved. */
uint32_t vuma_adapter_shared_buffer_arena_defer_release(uint64_t handle, vuma_arena_buffer buffer);
uint32_t vuma_adapter_shared_buffer_arena_collect(uint64_t handle, uint64_t* collected);

typedef struct vuma_shared_render_target_request {
    vuma_shared_name worker;
    vuma_shared_name resource;
    vuma_shared_name producer;
    vuma_shared_name consumer;
    uint32_t width;
    uint32_t height;
    const uint8_t* initial;
    size_t initial_length;
    uint64_t local_cap;
} vuma_shared_render_target_request;

typedef uint32_t (*vuma_shared_render_step)(uintptr_t context, uint64_t ready);

/* Lease one 1..256 pixel RGBA8 render target per dimension with tightly
 * packed initial bytes. The exchange thread calls the consumer with 1,
 * 0 (evicted), and 2 (restored). During a resident handoff finish all GPU
 * use, return to COMMON, signal the consumer fence, and release imports.
 * Do not use the target during the evicted callback. Keep all inputs and
 * the callback context live throughout the call and do not unwind. */
uint32_t vuma_adapter_shared_render_target_cycle(uint32_t mode,
    const vuma_shared_render_target_request* request, vuma_shared_render_step step, uintptr_t context);

/* Float render target variant. Initial data uses four tightly packed
 * little-endian 32-bit floats per pixel. All other cycle rules are the same. */
uint32_t vuma_adapter_shared_render_target_rgba32f_cycle(uint32_t mode,
    const vuma_shared_render_target_request* request, vuma_shared_render_step step, uintptr_t context);

/* Optional ABI 1 export. Run 1 to 32 migrations on one RGBA32F target using
 * the paired texture worker. The callback sees 1, 0, 2, 0, and so on.
 * Signal each nonzero value before returning, including the last one.
 * Return nonzero to stop the session. All single-cycle handoff rules apply. */
uint32_t vuma_adapter_shared_render_target_rgba32f_cycles(uint32_t mode,
    const vuma_shared_render_target_request* request, uint32_t cycles,
    vuma_shared_render_step step, uintptr_t context);

typedef struct vuma_shared_read_request {
    vuma_shared_name worker;
    vuma_shared_name resource;
    vuma_shared_name fence;
    uint64_t ready;
    uint64_t offset;
} vuma_shared_read_request;

/* Read 1 byte to 1 MiB using VUMA-owned readback storage. Keep the resource
 * exclusively available in COMMON and signal its fence after GPU writes.
 * Output must be writable and separate from the immutable inputs. It is
 * only updated on success. Use VUMA_D3D12 or VUMA_D3D12_REQUIRE_DEBUG. */
uint32_t vuma_adapter_shared_read(uint32_t mode, const vuma_shared_read_request* request,
                                  uint8_t* output, size_t length);

typedef struct vuma_shared_shader_member {
    uint32_t slot;
    uint32_t reserved;
    uint64_t ready;
} vuma_shared_shader_member;

typedef uint32_t (*vuma_shared_next_group)(uintptr_t context);
typedef uint32_t (*vuma_shared_shader_group_use)(uintptr_t context,
    const vuma_shared_shader_member* members, size_t count);

/* The source returns a bitmask of requested slots or zero to finish. The
 * consumer receives every requested slot, ordered by index. The member
 * array is readable only during the callback. Finish GPU work, transition
 * all resources to COMMON, signal their consumer fences, and close imports.
 * Other lifetime and threading rules match vuma_adapter_shared_shader_live. */
uint32_t vuma_adapter_shared_shader_groups(const vuma_shared_shader_session* request,
    vuma_shared_next_group next_group, vuma_shared_shader_group_use use_group, uintptr_t context);

#ifdef __cplusplus
}
#endif

#endif
