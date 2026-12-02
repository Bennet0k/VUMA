# SPDX-License-Identifier: MPL-2.0

param([switch]$RequireDebugLayer)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'gpu-build.ps1')
$root = Split-Path $PSScriptRoot -Parent
$out = Join-Path $root 'target/gpu-queues'
$worker = Join-Path $out 'worker.exe'
$shader = Join-Path $out 'buffer_write.dxil'
Build-VumaGpuProgram -Source (Join-Path $root 'crates/vuma-d3d12/native/queue_worker.cpp') -Output $worker
Build-VumaGpuShader -Source (Join-Path $root 'shaders/buffer_write.hlsl') -Output $shader

Push-Location $root
try {
    $report = cargo run --quiet --locked -p vuma-cli -- gpu-queues $worker $shader
    if ($LASTEXITCODE -ne 0 -or !($report -match 'copy_fence=4 \| compute_fence=2') -or
        !($report -match 'jobs=2 \| bytes_verified=8192')) {
        throw 'Cross-queue workload failed.'
    }
    if ($RequireDebugLayer -and !($report -match 'debug_layer=enabled')) { throw 'The D3D12 debug layer is required.' }
    $report
} finally { Pop-Location }
