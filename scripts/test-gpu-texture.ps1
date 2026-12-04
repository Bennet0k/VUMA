# SPDX-License-Identifier: MPL-2.0

param([switch]$RequireDebugLayer, [switch]$VerifyPresent)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'gpu-build.ps1')
$root = Split-Path $PSScriptRoot -Parent
$worker = Join-Path $root 'target/gpu-texture/worker.exe'
Build-VumaGpuProgram -Source (Join-Path $root 'crates/vuma-d3d12/native/texture_worker.cpp') -Output $worker

$drawClient = Join-Path $root 'target/gpu-texture/draw-client.exe'
$vs = Join-Path $root 'target/gpu-texture/draw-vs.dxil'
$ps = Join-Path $root 'target/gpu-texture/draw-ps.dxil'
$drawShader = Join-Path $root 'tests/gpu/shared_texture_draw.hlsl'
Build-VumaGpuProgram -Source (Join-Path $root 'tests/gpu/shared_texture_draw.cpp') -Output $drawClient
Build-VumaGpuShader -Source $drawShader -Output $vs -Profile vs_6_0 -EntryPoint vertex_main
Build-VumaGpuShader -Source $drawShader -Output $ps -Profile ps_6_0 -EntryPoint pixel_main

$previousPresent = $env:VUMA_TEXTURE_VERIFY_PRESENT
$previousDraw = $env:VUMA_TEXTURE_DRAW_CLIENT
$previousVs = $env:VUMA_TEXTURE_DRAW_VS
$previousPs = $env:VUMA_TEXTURE_DRAW_PS
$previousWorker = $env:VUMA_TEXTURE_WORKER
$previousDebug = $env:VUMA_REQUIRE_DEBUG_LAYER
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
    $bc1 = cargo run --quiet --locked -p vuma-cli -- gpu-texture-bc1 $worker
    if ($LASTEXITCODE -ne 0 -or !($bc1 -match 'format=BC1 \| guest_pitch=64 \| native_pitch=256 \| bytes_verified=240 \| padding=preserved') -or
        ($RequireDebugLayer -and !($bc1 -match 'debug_layer=enabled'))) {
        throw 'BC1 texture test failed verification.'
    }
    $bc1
    $bc1Mips = cargo run --quiet --locked -p vuma-cli -- gpu-texture-bc1-mips $worker
    if ($LASTEXITCODE -ne 0 -or !($bc1Mips -match 'format=BC1 \| mips=5 \| replaced_mip=4 \| bytes_verified=400 \| padding=preserved') -or
        ($RequireDebugLayer -and !($bc1Mips -match 'debug_layer=enabled'))) {
        throw 'BC1 mip isolation failed verification.'
    }
    $bc1Mips
    $env:VUMA_TEXTURE_VERIFY_PRESENT = if ($VerifyPresent) { '1' } else { $null }
    $env:VUMA_TEXTURE_DRAW_CLIENT = $drawClient
    $env:VUMA_TEXTURE_DRAW_VS = $vs
    $env:VUMA_TEXTURE_DRAW_PS = $ps
    $env:VUMA_TEXTURE_WORKER = $worker
    $env:VUMA_REQUIRE_DEBUG_LAYER = if ($RequireDebugLayer) { '1' } else { $null }
    cargo test --locked -p vuma-d3d12 --lib texture::shared_texture_tests::shared_rgba8_texture_survives_independent_import_until_retirement -- --ignored --exact --nocapture
    if ($LASTEXITCODE -ne 0) { throw 'Shared RGBA8 texture ownership verification failed.' }
    cargo test --locked -p vuma-d3d12 --lib texture::shared_texture_tests::two_drawn_targets_hold_budget_until_retirement -- --ignored --exact --nocapture
    if ($LASTEXITCODE -ne 0) { throw 'Overlapping shared render target verification failed.' }
    cargo test --locked -p vuma-d3d12 --lib texture::shared_texture_tests::float_target_keeps_successive_frames_across_migrations -- --ignored --exact --nocapture
    if ($LASTEXITCODE -ne 0) { throw 'Repeated shared render target migration verification failed.' }
} finally {
    $env:VUMA_TEXTURE_VERIFY_PRESENT = $previousPresent
    $env:VUMA_TEXTURE_DRAW_CLIENT = $previousDraw
    $env:VUMA_TEXTURE_DRAW_VS = $previousVs
    $env:VUMA_TEXTURE_DRAW_PS = $previousPs
    $env:VUMA_TEXTURE_WORKER = $previousWorker
    $env:VUMA_REQUIRE_DEBUG_LAYER = $previousDebug
    Pop-Location
}
