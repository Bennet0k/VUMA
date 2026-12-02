# SPDX-License-Identifier: MPL-2.0

param([switch]$RequireDebugLayer)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'gpu-build.ps1')
$root = Split-Path $PSScriptRoot -Parent
$worker = Join-Path $root 'target/gpu-texture/worker.exe'
Build-VumaGpuProgram -Source (Join-Path $root 'crates/vuma-d3d12/native/texture_worker.cpp') -Output $worker

Push-Location $root
try {
    $result = cargo run --quiet --locked -p vuma-cli -- gpu-texture $worker
    if ($LASTEXITCODE -ne 0 -or !($result -match 'guest_pitch=160 \| native_pitch=256 \| bytes_verified=5624 \| padding=preserved') -or
        ($RequireDebugLayer -and !($result -match 'debug_layer=enabled'))) {
        throw 'RGBA8 texture test failed verification.'
    }
    $result
    $mips = cargo run --quiet --locked -p vuma-cli -- gpu-texture-mips $worker
    if ($LASTEXITCODE -ne 0 -or !($mips -match 'mips=4 \| replaced_mip=2 \| bytes_verified=7272 \| padding=preserved') -or
        ($RequireDebugLayer -and !($mips -match 'debug_layer=enabled'))) {
        throw 'RGBA8 mip isolation failed verification.'
    }
    $mips
} finally { Pop-Location }
