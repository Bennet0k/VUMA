# Hardware compatibility

## Local hardware validation · 2026-12-02

| Item | Observed |
| --- | --- |
| OS | Windows 11 Pro x64, build 26200 |
| CPU | Intel Core i5-9400F |
| GPU | NVIDIA GeForce GTX 1660 |
| Driver | 32.0.16.2140 |
| Windows SDK | 10.0.26100.0 |
| DXC | 1.9.0.5512 |
| Device capabilities | Tiled resources enum value 4, UMA false, CacheCoherentUMA false, GPUUploadHeapSupported false |
| Compute test | 4096 correct bytes, two dispatches, one 4096-byte upload, one 4096-byte final readback |
| Debug layer | Enabled through Windows Graphics Tools. The final probe passed with zero warnings or errors. |
| Rust-driven hardware workload | Fence 1 confirmed, 4,096 correct bytes, host epoch 1 → 2 after readback. The standalone and Rust-driven paths both passed with validation. |
| Unsignaled fence check | A test worker queued actual GPU work without signaling its fence. After its timeout the Rust page, epochs, and modeled counters were unchanged. A new worker passed the retry. |
| Sparse probe | Reserved 262,144 bytes, allocated one 65,536-byte heap, and reused one physical tile across two virtual offsets after waiting for fence 1. Three mapping calls, final fence 2, and 8,192 correct bytes with the debug layer enabled. The committed-buffer control also passed. |
| Rust sparse pool | Two reserved buffers totaling 524,288 virtual bytes used a 131,072-byte heap. One tile moved after fence 1 while the second resource retained its data. Four mapping calls and 16,384 verified bytes. The forced committed control allocated 524,288 bytes and used no tile mapping calls. |
| DXGI residency probe | During the local-buffer run the local budget was 5,450,498,048 bytes. Local process usage changed from 12,877,824 bytes active to 12,812,288 after eviction and returned to 12,877,824 after restoration. All 4,096 bytes survived. A zero policy cap selected the staged path and also verified 4,096 bytes. |
| Adaptive residency | Under a 128 KiB local policy cap one of two 64 KiB buffers was pinned. Rust admitted the newcomer by selecting the other buffer after fence 1. The worker restored the victim and verified 24,576 bytes per run for both pin choices with debug validation. |

The tiled-resources value comes from the device capability query. The sparse test accesses only mapped ranges and measures heap allocation size, not actual VRAM residency. The fallback's committed path was tested explicitly. The automatic unsupported-tier branch and AMD, Intel Arc, integrated UMA, and Windows 10 remain unverified on hardware.
