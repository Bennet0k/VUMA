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
    VUMA_REFERENCE = 0,
    VUMA_D3D12 = 1,
    VUMA_D3D12_REQUIRE_DEBUG = 2,
    VUMA_BUFFER_BYTES = 4096
};

uint32_t vuma_adapter_abi_version(void);

/* Pass an initialized, writable buffer of exactly VUMA_BUFFER_BYTES.
 * VUMA_D3D12 and VUMA_D3D12_REQUIRE_DEBUG accept two UTF-8 paths, each 1 to 32768 bytes without
 * embedded NUL. The latter requires debug validation. Reference ignores the paths. Keep all ranges alive and prevent concurrent writes during
 * the call. A nonzero result leaves the caller's buffer unchanged. */
uint32_t vuma_adapter_transform(uint8_t* buffer, size_t length, uint32_t mode,
                                const uint8_t* worker, size_t worker_length,
                                const uint8_t* shader, size_t shader_length);

#ifdef __cplusplus
}
#endif

#endif
