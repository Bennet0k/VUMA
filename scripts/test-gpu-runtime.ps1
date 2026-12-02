# SPDX-License-Identifier: MPL-2.0

param([switch]$RequireDebugLayer)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'gpu-build.ps1')
$root = Split-Path $PSScriptRoot -Parent
$out = Join-Path $root 'target/gpu-runtime'
$worker = Join-Path $out 'vuma-d3d12-worker.exe'
$timeoutWorker = Join-Path $out 'vuma-d3d12-timeout-test.exe'
$shader = Join-Path $out 'buffer_write.dxil'
$source = Join-Path $root 'crates/vuma-d3d12/native/worker.cpp'
Build-VumaGpuShader -Source (Join-Path $root 'shaders/buffer_write.hlsl') -Output $shader
Build-VumaGpuProgram -Source $source -Output $worker
Build-VumaGpuProgram -Source $source -Output $timeoutWorker -UnsignaledFenceTest

Push-Location $root
try {
    $artifacts = @{
        'VUMA_D3D12_TEST_TIMEOUT_WORKER' = $timeoutWorker
        'VUMA_D3D12_TEST_WORKER' = $worker
        'VUMA_D3D12_TEST_SHADER' = $shader
    }
    $previous = @{}
    try {
        foreach ($name in $artifacts.Keys) {
            $previous[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
            [Environment]::SetEnvironmentVariable($name, $artifacts[$name], 'Process')
        }
        cargo test --quiet --locked -p vuma-d3d12 --test hardware hardware_timeout_preserves_page_before_successful_retry -- --ignored --exact
        if ($LASTEXITCODE -ne 0) { throw 'Hardware timeout and retry test failed.' }
    } finally {
        foreach ($name in $previous.Keys) {
            [Environment]::SetEnvironmentVariable($name, $previous[$name], 'Process')
        }
    }
    Write-Output 'PASS | unsignaled hardware fence preserved page and epochs before a verified retry'

    $report = cargo run --quiet --locked -p vuma-cli -- gpu-workload $worker $shader
    if ($LASTEXITCODE -ne 0) { throw 'Rust hardware workload failed.' }
    if ($RequireDebugLayer -and !($report -match 'debug_layer=enabled')) {
        throw 'The D3D12 debug layer is required for this run.'
    }
    $report
} finally { Pop-Location }
