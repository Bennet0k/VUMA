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

The tiled-resources value comes from the device capability query. Reserved resources, tile mappings, and platform-specific fallbacks require separate tests. AMD, Intel Arc, integrated UMA, and Windows 10 are unvalidated targets.
