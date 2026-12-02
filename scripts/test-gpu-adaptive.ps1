# SPDX-License-Identifier: MPL-2.0

param([switch]$RequireDebugLayer)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'gpu-build.ps1')
$root = Split-Path $PSScriptRoot -Parent
$worker = Join-Path $root 'target/gpu-adaptive/worker.exe'
Build-VumaGpuProgram -Source (Join-Path $root 'crates/vuma-d3d12/native/adaptive_worker.cpp') -Output $worker

Push-Location $root
try {
    foreach ($pinned in 0, 1) {
        $report = cargo run --quiet --locked -p vuma-cli -- gpu-adaptive $worker $pinned
        $expected = 'pinned={0} victim={1} \| fences=3 \| bytes_verified=24576' -f $pinned, (1 - $pinned)
        if ($LASTEXITCODE -ne 0 -or !($report -match $expected) -or
            ($RequireDebugLayer -and !($report -match 'debug_layer=enabled'))) {
            throw 'Adaptive residency hardware verification failed.'
        }
        $report
    }
} finally { Pop-Location }
