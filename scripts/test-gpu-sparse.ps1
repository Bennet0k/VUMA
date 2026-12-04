# SPDX-License-Identifier: MPL-2.0

param([switch]$RequireDebugLayer, [switch]$RequireSparse)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'gpu-build.ps1')
$root = Split-Path $PSScriptRoot -Parent
$out = Join-Path $root 'target/gpu-sparse'
$exe = Join-Path $out 'sparse-probe.exe'
Build-VumaGpuProgram -Source (Join-Path $root 'tests/gpu/sparse_probe.cpp') -Output $exe

if ($RequireDebugLayer) { $debugArg = @('--require-debug') } else { $debugArg = @() }
$baseline = & $exe --committed @debugArg
if ($LASTEXITCODE -ne 0 -or !($baseline -match 'PASS \| committed \| bytes_verified=8192 \| last_fence=2')) {
    throw 'The committed buffer control did not pass.'
}
$baseline

$sparseArgs = @($debugArg)
if ($RequireSparse) { $sparseArgs += '--require-sparse' }
$report = & $exe @sparseArgs
if ($LASTEXITCODE -ne 0) { throw 'The sparse experiment failed.' }
if ($report -match 'PASS \| reserved \| bytes_verified=8192 \| last_fence=2') {
    if (!($report -match 'virtual_bytes=262144 \| heap_bytes=65536 \| mapped_tiles_at_once=1 \| mapping_calls=3')) {
        throw 'Unexpected sparse allocation or mapping counters.'
    }
} elseif ($RequireSparse -or !($report -match 'SKIP \| sparse unsupported') -or
          !($report -match 'PASS \| committed \| bytes_verified=8192 \| last_fence=2')) {
    throw 'Expected a validated sparse mapping or an explicit unsupported-capability fallback.'
}
$report

$overlap = Join-Path $out 'placed-buffer-overlap.exe'
Build-VumaGpuProgram -Source (Join-Path $root 'tests/gpu/placed_buffer_overlap.cpp') -Output $overlap
$sharedWorker = Join-Path $out 'shared-worker.exe'
Build-VumaGpuProgram -Source (Join-Path $root 'crates/vuma-d3d12/native/shared_read_worker.cpp') -Output $sharedWorker
$previousDebug = $env:VUMA_REQUIRE_DEBUG_LAYER
$previousShared = $env:VUMA_SHARED_WORKER
$previousOverlap = $env:VUMA_PLACED_OVERLAP_PROBE
Push-Location $root
try {
    if ($RequireDebugLayer) { $env:VUMA_REQUIRE_DEBUG_LAYER = '1' }
    $env:VUMA_SHARED_WORKER = $sharedWorker
    $env:VUMA_PLACED_OVERLAP_PROBE = $overlap
    cargo test --locked -p vuma-d3d12 --lib shared::tests::placed_heap_plan_counts_overlapping_ranges_once -- --ignored --exact --nocapture
    if ($LASTEXITCODE -ne 0) { throw 'Overlapping placed buffer verification failed.' }
} finally {
    $env:VUMA_REQUIRE_DEBUG_LAYER = $previousDebug
    $env:VUMA_SHARED_WORKER = $previousShared
    $env:VUMA_PLACED_OVERLAP_PROBE = $previousOverlap
    Pop-Location
}
