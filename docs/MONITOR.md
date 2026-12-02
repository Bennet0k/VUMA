# Monitor

Launch with `.\scripts\run-monitor.ps1`. The Windows Forms dashboard invokes `vuma-cli workload --json` on opening and when pressing **Run workload**. The chart and table show bytes and operation counts for reference, eager, and lazy backends. Both modeled copies use CPU memory.

The local payload carries a schema version, runtime version, mode, comparison status, payload length, and per-backend counters. The current schema is version 1. Errors are displayed in the status row. Use `.\scripts\run-monitor.ps1 -SmokeTest` to exercise startup, telemetry parsing, and refresh. Add `-Screenshot target/monitor.png` to capture a PNG during the smoke test.

## Hardware queue replay

```powershell
.\scripts\test-gpu-queues.ps1 -RequireDebugLayer -ReportPath target/queues.json
.\scripts\run-monitor.ps1 -QueueReport target/queues.json
```

The capture contains the number of verified jobs, both completed fences and the GPU timing intervals for upload, compute and readback. The chart shows duration in microseconds. The table shows calibrated timestamps in nanoseconds relative to the copy queue calibration. **Reload capture** reads the file again. If the adapter cannot timestamp copy work, the capture still shows the verified bytes and fences.

## Follow a local capture feed

Run the producer and Monitor in separate PowerShell windows.

```powershell
.\scripts\test-gpu-queues.ps1 -RequireDebugLayer -ReportPath target/queues-live.json -Captures 10
.\scripts\run-monitor.ps1 -QueueReport target/queues-live.json -Follow
```

The producer validates each hardware result before replacing the report. The Monitor follows the latest report through a desktop timer, keeps the last rendered result if a replacement is invalid, and displays the capture index. Select an earlier capture from the menu to inspect it while the feed continues. **Follow latest capture** returns to the newest result. The Monitor keeps up to 30 distinct reports seen in the current window. The producer exits after the requested capture count.


## DXGI budget and residency replay

```powershell
.\scripts\test-gpu-residency.ps1 -RequireDebugLayer -ReportPath target/residency.json
.\scripts\run-monitor.ps1 -ResidencyReport target/residency.json
```

The chart shows reported local and non-local memory usage in MiB. The table shows exact usage and budget in bytes alongside the placement for each step. The status shows eviction and restoration counts.


## Sparse tile mapping replay

```powershell
.\scripts\test-gpu-sparse-runtime.ps1 -RequireDebugLayer -RequireSparse -ReportPath target/sparse.json
.\scripts\run-monitor.ps1 -SparseReport target/sparse.json
```

The chart shows mapping calls and uploads by completed fence. The table shows which buffer and virtual tile each stage accessed. The footer shows virtual, allocated, and verified bytes. A capture from the committed control shows zero mapping calls.


## Queue session replay

```powershell
.\scripts\test-gpu-queues.ps1 -RequireDebugLayer -SessionReport target/queue-session.json
.\scripts\run-monitor.ps1 -QueueReport target/queue-session.json
```

The example saves ten batches from the same worker. Select any batch to see its stage intervals and cumulative fences. Each batch uses its own clock calibration. Adapters without copy queue timestamp support still report fences and verified bytes.


To include DXGI event and timeout counts in the residency view, generate a watched capture with `-WatchReportPath target/residency-watch.json` and open it with `-ResidencyReport target/residency-watch.json`. Both wake paths refresh the reported budget before Rust chooses a placement. [DXGI budget notification API](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_4/nf-dxgi1_4-idxgiadapter3-registervideomemorybudgetchangenotificationevent)
