# SPDX-License-Identifier: MPL-2.0

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'gpu-build.ps1')
$root = Split-Path $PSScriptRoot -Parent
$out = Join-Path $root 'target/gpu-probe'
$shader = Join-Path $out 'buffer_write.dxil'
$exe = Join-Path $out 'buffer-probe.exe'
Build-VumaGpuShader -Source (Join-Path $root 'shaders/buffer_write.hlsl') -Output $shader
Build-VumaGpuProgram -Source (Join-Path $root 'tests/gpu/buffer_probe.cpp') -Output $exe
& $exe $shader
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
