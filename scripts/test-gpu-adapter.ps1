# SPDX-License-Identifier: MPL-2.0

param([switch]$RequireDebugLayer)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'gpu-build.ps1')
$root = Split-Path $PSScriptRoot -Parent
$out = Join-Path $root 'target/gpu-adapter'
$worker = Join-Path $out 'worker.exe'
$queueWorker = Join-Path $out 'queue-worker.exe'
$badQueueWorker = Join-Path $out 'queue-worker-interrupt.exe'
$timeoutWorker = Join-Path $out 'worker-timeout-test.exe'
$residencyWorker = Join-Path $out 'residency-worker.exe'
$sharedWorker = Join-Path $out 'shared-worker.exe'
$textureWorker = Join-Path $out 'texture-worker.exe'
$shader = Join-Path $out 'buffer_write.dxil'
$client = Join-Path $out 'adapter-client.exe'
Build-VumaGpuProgram -Source (Join-Path $root 'crates/vuma-d3d12/native/worker.cpp') -Output $worker
Build-VumaGpuProgram -Source (Join-Path $root 'crates/vuma-d3d12/native/worker.cpp') -Output $timeoutWorker -UnsignaledFenceTest
$queueSource = Join-Path $root 'crates/vuma-d3d12/native/queue_worker.cpp'
Build-VumaGpuProgram -Source $queueSource -Output $queueWorker
Build-VumaGpuProgram -Source $queueSource -Output $badQueueWorker -UnsignaledFenceTest
Build-VumaGpuProgram -Source (Join-Path $root 'crates/vuma-d3d12/native/residency_worker.cpp') -Output $residencyWorker
Build-VumaGpuProgram -Source (Join-Path $root 'crates/vuma-d3d12/native/shared_read_worker.cpp') -Output $sharedWorker
Build-VumaGpuProgram -Source (Join-Path $root 'crates/vuma-d3d12/native/texture_worker.cpp') -Output $textureWorker
Build-VumaGpuProgram -Source (Join-Path $root 'tests/gpu/adapter_client.cpp') -Output $client
Build-VumaGpuShader -Source (Join-Path $root 'shaders/buffer_write.hlsl') -Output $shader

Push-Location $root
try {
    cargo build --locked -p vuma-adapter
    if ($LASTEXITCODE -ne 0) { throw 'Adapter build failed.' }
    $metadata = cargo metadata --locked --format-version 1 --no-deps | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Cannot locate the adapter library.' }
    $dll = Join-Path $metadata.target_directory 'debug/vuma_adapter.dll'
    & $client $dll $worker $shader ([int][bool]$RequireDebugLayer) $timeoutWorker $queueWorker $badQueueWorker $residencyWorker $sharedWorker $textureWorker
    if ($LASTEXITCODE -ne 0) { throw "Native adapter client failed with code $LASTEXITCODE." }
} finally { Pop-Location }
