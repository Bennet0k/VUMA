# Monitor

Launch with `.\scripts\run-monitor.ps1`. The Windows Forms dashboard invokes `vuma-cli workload --json` on opening and when pressing **Run workload**. The chart and table show bytes and operation counts for reference, eager, and lazy backends. Both modeled copies use CPU memory.

The local payload carries a schema version, runtime version, mode, comparison status, payload length, and per-backend counters. The current schema is version 1. Errors are displayed in the status row. Use `.\scripts\run-monitor.ps1 -SmokeTest` to exercise startup, telemetry parsing, and refresh. Add `-Screenshot target/monitor.png` to capture a PNG during the smoke test.
