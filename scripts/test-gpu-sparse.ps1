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
$previousDebug = $env:VUMA_REQUIRE_DEBUG_LAYER
try {
    if ($RequireDebugLayer) { $env:VUMA_REQUIRE_DEBUG_LAYER = '1' }
    $result = & $overlap
    if ($LASTEXITCODE -ne 0 -or !($result -match 'PASS \| placed_overlap \| heap_bytes=196608 \| shared_bytes=65536 \| imported_heap=1 \| cross_process=1 \| consumer_fence=2') -or
        ($RequireDebugLayer -and !($result -match 'debug=1'))) {
        throw 'Overlapping placed buffer verification failed.'
    }
    $result
} finally {
    $env:VUMA_REQUIRE_DEBUG_LAYER = $previousDebug
}
