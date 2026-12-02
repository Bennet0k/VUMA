# SPDX-License-Identifier: MPL-2.0

param([switch]$RequireDebugLayer, [string]$ReportPath, [string]$WatchReportPath)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'gpu-build.ps1')
$root = Split-Path $PSScriptRoot -Parent
if ($ReportPath) { $ReportPath = [IO.Path]::GetFullPath($ReportPath) }
if ($WatchReportPath) { $WatchReportPath = [IO.Path]::GetFullPath($WatchReportPath) }
$worker = Join-Path $root 'target/gpu-residency/worker.exe'
Build-VumaGpuProgram -Source (Join-Path $root 'crates/vuma-d3d12/native/residency_worker.cpp') -Output $worker

Push-Location $root
try {
    $resident = cargo run --quiet --locked -p vuma-cli -- gpu-residency $worker 65536
    if ($LASTEXITCODE -ne 0 -or !($resident -match 'placement=Resident') -or
        !($resident -match 'bytes_verified=4096 \| evict_calls=1 \| make_resident_calls=1')) {
        throw 'Resident path or its budget check failed.'
    }
    $staged = cargo run --quiet --locked -p vuma-cli -- gpu-residency $worker 0
    if ($LASTEXITCODE -ne 0 -or !($staged -match 'placement=Staged') -or
        !($staged -match 'bytes_verified=4096 \| evict_calls=0 \| make_resident_calls=0')) {
        throw 'Staged path under synthetic pressure failed.'
    }
    if ($RequireDebugLayer -and (!($resident -match 'debug_layer=enabled') -or !($staged -match 'debug_layer=enabled'))) {
        throw 'The D3D12 debug layer is required.'
    }
    $resident
    $staged
    $session = cargo run --quiet --locked -p vuma-cli -- gpu-residency-session $worker
    if ($LASTEXITCODE -ne 0 -or !($session -match 'steps=5 \| fence=7 \| evictions=2 \| restorations=2 \| bytes_verified=28672') -or
        ($RequireDebugLayer -and !($session -match 'debug_layer=enabled'))) {
        throw 'Repeated residency decisions failed verification.'
    }
    $session
    $watched = cargo run --quiet --locked -p vuma-cli -- gpu-residency-watch $worker
    $wait = [regex]::Match(($watched -join "`n"), 'notifications=(\d+) \| timeouts=(\d+)')
    if ($LASTEXITCODE -ne 0 -or !($watched -match 'steps=5 \| fence=7 \| evictions=2 \| restorations=2 \| bytes_verified=28672') -or
        !$wait.Success -or ([int]$wait.Groups[1].Value + [int]$wait.Groups[2].Value) -ne 5 -or
        ($RequireDebugLayer -and !($watched -match 'debug_layer=enabled'))) {
        throw 'DXGI budget notification session failed verification.'
    }
    $watched
    $previousWorker = $env:VUMA_RESIDENCY_WORKER
    $previousDebug = $env:VUMA_REQUIRE_DEBUG_LAYER
    try {
        $env:VUMA_RESIDENCY_WORKER = $worker
        $env:VUMA_REQUIRE_DEBUG_LAYER = if ($RequireDebugLayer) { '1' } else { $null }
        cargo test --quiet --locked -p vuma-d3d12 --lib residency::tests::caller_requests_use_real_residency_worker -- --ignored --exact --nocapture
        if ($LASTEXITCODE -ne 0) { throw 'Caller-driven residency requests failed verification.' }
        cargo test --quiet --locked -p vuma-d3d12 --lib residency::tests::pair_preserves_two_buffers_under_real_dxgi_pressure -- --ignored --exact --nocapture
        if ($LASTEXITCODE -ne 0) { throw 'Paired residency requests failed verification.' }
    } finally {
        $env:VUMA_RESIDENCY_WORKER = $previousWorker
        $env:VUMA_REQUIRE_DEBUG_LAYER = $previousDebug
    }
    $captures = @(
        @{ Path = $ReportPath; Command = 'gpu-residency-session'; Waits = 0 },
        @{ Path = $WatchReportPath; Command = 'gpu-residency-watch'; Waits = 5 }
    )
    foreach ($spec in $captures) {
        if (!$spec.Path) { continue }
        $json = cargo run --quiet --locked -p vuma-cli -- $spec.Command $worker --json
        if ($LASTEXITCODE -ne 0) { throw 'Residency capture failed.' }
        $capture = $json | ConvertFrom-Json
        if ($capture.schema -ne 1 -or $capture.mode -ne 'hardware-residency' -or
            !$capture.correct -or $capture.steps.Count -ne 5 -or
            ($capture.notifications + $capture.wait_timeouts) -ne $spec.Waits -or
            ($RequireDebugLayer -and !$capture.debug_layer)) {
            throw 'Residency capture did not pass validation.'
        }
        [IO.File]::WriteAllText($spec.Path, ($json -join "`n"))
    }
} finally { Pop-Location }
