# SPDX-License-Identifier: MPL-2.0

param([switch]$RequireDebugLayer)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'gpu-build.ps1')
$root = Split-Path $PSScriptRoot -Parent
$out = Join-Path $root 'target/gpu-dirty-copy'
$worker = Join-Path $out 'worker.exe'
$failure = Join-Path $out 'worker-unsignaled.exe'
$source = Join-Path $root 'crates/vuma-d3d12/native/patch_worker.cpp'
Build-VumaGpuProgram -Source $source -Output $worker
Build-VumaGpuProgram -Source $source -Output $failure -UnsignaledFenceTest

Push-Location $root
try {
    $result = cargo run --quiet --locked -p vuma-cli -- gpu-dirty-copy $worker $failure
    if ($LASTEXITCODE -ne 0 -or !($result -match 'exact.*patch_bytes=128 \| runs=2') -or
        !($result -match 'interval.*patch_bytes=4096 \| runs=1') -or
        !($result -match 'Unsignaled patch fence preserved the destination epoch and counters') -or
        ($RequireDebugLayer -and @($result -match 'debug_layer=enabled').Count -ne 2)) {
        throw 'D3D12 dirty copy verification failed.'
    }
    $result
    $session = cargo run --quiet --locked -p vuma-cli -- gpu-dirty-session $worker $failure
    if ($LASTEXITCODE -ne 0 -or !($session -match 'patches=3 \| initial_uploads=1 \| patch_bytes=160 \| verified_bytes=12288 \| fence=4') -or
        !($session -match 'recovered from an unsignaled second patch') -or
        ($RequireDebugLayer -and !($session -match 'debug_layer=enabled'))) {
        throw 'D3D12 dirty session verification failed.'
    }
    $session
} finally { Pop-Location }
