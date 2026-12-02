# SPDX-License-Identifier: MPL-2.0

param([switch]$Warp, [switch]$RequireDebugLayer)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'gpu-build.ps1')
$root = Split-Path $PSScriptRoot -Parent
$out = Join-Path $root $(if ($Warp) { 'target/warp-probe' } else { 'target/gpu-probe' })
$shader = Join-Path $out 'buffer_write.dxil'
$exe = Join-Path $out 'buffer-probe.exe'
Build-VumaGpuShader -Source (Join-Path $root 'shaders/buffer_write.hlsl') -Output $shader
Build-VumaGpuProgram -Source (Join-Path $root 'tests/gpu/buffer_probe.cpp') -Output $exe
$arguments = @($shader)
if ($Warp) { $arguments += '--warp' }
$result = & $exe @arguments
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$result
if ($RequireDebugLayer -and !($result -match 'Debug layer: enabled')) {
    throw 'The D3D12 debug layer is required.'
}
