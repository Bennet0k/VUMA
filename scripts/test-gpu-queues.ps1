# SPDX-License-Identifier: MPL-2.0

param(
    [switch]$RequireDebugLayer,
    [switch]$Stress,
    [string]$ReportPath,
    [string]$OverlapReport,
    [string]$StartReport,
    [string]$PoolReport,
    [string]$SessionReport,
    [ValidateRange(1, 120)][int]$Captures = 1,
    [ValidateRange(250, 60000)][int]$IntervalMilliseconds = 1000
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'gpu-build.ps1')
$root = Split-Path $PSScriptRoot -Parent
$out = Join-Path $root 'target/gpu-queues'
$worker = Join-Path $out 'worker.exe'
$shader = Join-Path $out 'buffer_write.dxil'
if ($ReportPath) { $ReportPath = [IO.Path]::GetFullPath($ReportPath) }
if ($OverlapReport) { $OverlapReport = [IO.Path]::GetFullPath($OverlapReport) }
if ($StartReport) { $StartReport = [IO.Path]::GetFullPath($StartReport) }
if ($PoolReport) { $PoolReport = [IO.Path]::GetFullPath($PoolReport) }
if ($SessionReport) { $SessionReport = [IO.Path]::GetFullPath($SessionReport) }
if ($Captures -gt 1 -and !$ReportPath) { throw 'Multiple captures require a report path.' }
Build-VumaGpuProgram -Source (Join-Path $root 'crates/vuma-d3d12/native/queue_worker.cpp') -Output $worker
Build-VumaGpuShader -Source (Join-Path $root 'shaders/buffer_write.hlsl') -Output $shader

function Measure-VumaWideTiming([int]$Blocks, [int]$Run, [bool]$CommonStart) {
    $arguments = @('run', '--quiet', '--locked', '--release', '-p', 'vuma-cli', '--',
        'gpu-queue-wide', $worker, $shader, $Blocks)
    if ($CommonStart) { $arguments += '--common-start' }
    $wide = cargo @arguments
    if ($LASTEXITCODE -ne 0 -or !($wide -match "bytes_per_job=$($Blocks * 4096) \| bytes_verified=$($Blocks * 8192)") -or
        ($RequireDebugLayer -and !($wide -match 'debug_layer=enabled'))) {
        throw 'Wide queue comparison failed.'
    }
    $timing = ($wide -match 'estimated_overlap_ns=' | Select-Object -First 1)
    $match = [regex]::Match([string]$timing, 'compute_begin_ns=(-?\d+) \| compute_end_ns=(-?\d+) \| upload_begin_ns=(-?\d+) \| upload_end_ns=(-?\d+) \| estimated_overlap_ns=(\d+)')
    if (!$match.Success) { throw 'The wide queue benchmark requires calibrated timestamps.' }
    [pscustomobject]@{
        run = $Run
        bytes_per_job = $Blocks * 4096
        launch = if ($CommonStart) { 'common-start' } else { 'incremental' }
        compute1_begin_ns = [long]$match.Groups[1].Value
        compute1_end_ns = [long]$match.Groups[2].Value
        upload2_begin_ns = [long]$match.Groups[3].Value
        upload2_end_ns = [long]$match.Groups[4].Value
        estimated_overlap_ns = [long]$match.Groups[5].Value
    }
}

Push-Location $root
try {
    $report = cargo run --quiet --locked -p vuma-cli -- gpu-queues $worker $shader
    if ($LASTEXITCODE -ne 0 -or !($report -match 'copy_fence=4 \| compute_fence=2') -or
        !($report -match 'jobs=2 \| bytes_verified=8192')) {
        throw 'Cross-queue workload failed.'
    }
    if ($RequireDebugLayer -and !($report -match 'debug_layer=enabled')) { throw 'The D3D12 debug layer is required.' }
    $report
    $session = cargo run --quiet --locked -p vuma-cli -- gpu-queue-session $worker $shader
    if ($LASTEXITCODE -ne 0 -or !($session -match 'batches=2 \| reused_slots=2 \| copy_fence=8 \| compute_fence=4 \| bytes_verified=16384') -or
        ($RequireDebugLayer -and !($session -match 'debug_layer=enabled'))) {
        throw 'Reusable queue session failed verification.'
    }
    $session
    $live = cargo run --quiet --locked -p vuma-cli -- gpu-queue-live $worker $shader
    if ($LASTEXITCODE -ne 0 -or !($live -match 'independent_batches=3 \| copy_fence=12 \| compute_fence=6 \| bytes_verified=24576') -or
        ($RequireDebugLayer -and !($live -match 'debug_layer=enabled'))) {
        throw 'Interactive GPU session failed verification.'
    }
    $live
    if ($Stress) {
        $stressResult = cargo run --quiet --locked -p vuma-cli -- gpu-queue-session $worker $shader 32
        if ($LASTEXITCODE -ne 0 -or !($stressResult -match 'batches=32 \| reused_slots=2 \| copy_fence=128 \| compute_fence=64 \| bytes_verified=262144') -or
            ($RequireDebugLayer -and !($stressResult -match 'debug_layer=enabled'))) {
            throw 'Queue session stress check failed verification.'
        }
        $stressResult
        $failureWorker = Join-Path $out 'worker-interrupt-test.exe'
        Build-VumaGpuProgram -Source (Join-Path $root 'crates/vuma-d3d12/native/queue_worker.cpp') -Output $failureWorker -UnsignaledFenceTest
        $fixtures = @{
            VUMA_D3D12_TEST_QUEUE_FAILURE = $failureWorker
            VUMA_D3D12_TEST_QUEUE_WORKER = $worker
            VUMA_D3D12_TEST_QUEUE_SHADER = $shader
            VUMA_D3D12_TEST_QUEUE_DEBUG = [string][int][bool]$RequireDebugLayer
        }
        $original = @{}
        try {
            foreach ($name in $fixtures.Keys) {
                $original[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
                [Environment]::SetEnvironmentVariable($name, $fixtures[$name], 'Process')
            }
            cargo test --quiet --locked -p vuma-d3d12 --test hardware interactive_queue_discards_a_failed_worker_and_reopens -- --ignored
            if ($LASTEXITCODE -ne 0) { throw 'Interactive worker failure recovery was not verified.' }
            cargo test --quiet --locked -p vuma-d3d12 --test hardware queue_pool_reuses_and_rotates_native_workers -- --ignored --exact
            if ($LASTEXITCODE -ne 0) { throw 'GPU pool reuse and rotation were not verified.' }
            Write-Output 'PASS | logical_sessions=33 | worker_generations=2 | bytes_verified=270336'
        } finally {
            foreach ($name in $original.Keys) {
                [Environment]::SetEnvironmentVariable($name, $original[$name], 'Process')
            }
        }
    }
    if ($SessionReport) {
        $json = cargo run --quiet --locked -p vuma-cli -- gpu-queue-live $worker $shader 10 --json
        if ($LASTEXITCODE -ne 0) { throw 'Queue session capture failed.' }
        $report = $json | ConvertFrom-Json
        if ($report.schema -ne 1 -or $report.mode -ne 'hardware-queue-session' -or
            !$report.correct -or $report.captures.Count -ne 10) { throw 'Invalid session capture.' }
        for ($index = 0; $index -lt $report.captures.Count; $index++) {
            $capture = $report.captures[$index]
            if (!$capture.correct -or $capture.jobs -ne 2 -or $capture.bytes_verified -ne 8192 -or
                $capture.copy_fence -ne (4 * ($index + 1)) -or $capture.compute_fence -ne (2 * ($index + 1)) -or
                ($RequireDebugLayer -and !$capture.debug_layer)) {
                throw 'Session batch was not verified.'
            }
        }
        [IO.File]::WriteAllText($SessionReport, ($json -join "`n"))
    }
    if ($PoolReport) {
        $csv = cargo run --quiet --locked --release -p vuma-cli -- gpu-benchmark-queue-pool $worker $shader 20
        if ($LASTEXITCODE -ne 0) { throw 'Queue pool benchmark did not complete.' }
        $rows = $csv | ConvertFrom-Csv
        if ($rows.Count -ne 40 -or @($rows | Where-Object { $_.mode -eq 'reused-worker' }).Count -ne 20 -or
            @($rows | Where-Object { $_.mode -eq 'fresh-worker' }).Count -ne 20 -or
            ($rows | Where-Object { $_.bytes_verified -ne '8192' -or ($RequireDebugLayer -and $_.debug_layer -ne 'true') })) {
            throw 'Queue pool benchmark reported incomplete or unverified samples.'
        }
        [IO.File]::WriteAllLines($PoolReport, [string[]]$csv)
        Write-Output "Queue pool benchmark report $PoolReport"
    }
    if ($OverlapReport) {
        $rows = foreach ($blocks in 16,256,2048) {
            for ($run = 1; $run -le 5; $run++) {
                Measure-VumaWideTiming $blocks $run $false
            }
        }
        $rows | Export-Csv -LiteralPath $OverlapReport -NoTypeInformation -Encoding UTF8
        Write-Output "Wide queue timing report $OverlapReport"
    }
    if ($StartReport) {
        $rows = foreach ($blocks in 256,2048) {
            for ($run = 1; $run -le 10; $run++) {
                $modes = if ($run % 2 -eq 0) { $false, $true } else { $true, $false }
                foreach ($common in $modes) { Measure-VumaWideTiming $blocks $run $common }
            }
        }
        $rows | Export-Csv -LiteralPath $StartReport -NoTypeInformation -Encoding UTF8
        Write-Output "Queue start fence report $StartReport"
    }
    if ($ReportPath) {
        for ($index = 1; $index -le $Captures; $index++) {
            $json = cargo run --quiet --locked -p vuma-cli -- gpu-queues $worker $shader --json
            if ($LASTEXITCODE -ne 0) { throw 'Hardware report capture failed.' }
            $capture = $json | ConvertFrom-Json
            if ($capture.schema -ne 1 -or $capture.mode -ne 'hardware-queues' -or
                !$capture.correct -or $capture.bytes_verified -ne 8192 -or
                ($RequireDebugLayer -and !$capture.debug_layer)) { throw 'Capture did not pass validation.' }
            $capture | Add-Member -NotePropertyName capture_index -NotePropertyValue $index
            $temporary = "$ReportPath.$([Guid]::NewGuid().ToString('N')).tmp"
            try {
                [IO.File]::WriteAllText($temporary, ($capture | ConvertTo-Json -Depth 8 -Compress))
                if ([IO.File]::Exists($ReportPath)) {
                    [IO.File]::Replace($temporary, $ReportPath, [NullString]::Value)
                } else {
                    [IO.File]::Move($temporary, $ReportPath)
                }
            } finally {
                if (Test-Path -LiteralPath $temporary -PathType Leaf) { Remove-Item -LiteralPath $temporary }
            }
            if ($index -lt $Captures) { Start-Sleep -Milliseconds $IntervalMilliseconds }
        }
    }
} finally { Pop-Location }
