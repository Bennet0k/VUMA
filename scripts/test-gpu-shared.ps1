# SPDX-License-Identifier: MPL-2.0

param([switch]$RequireDebugLayer, [string]$WorkerPath, [string]$BenchmarkCsv, [string]$ReuseBenchmarkCsv)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'gpu-build.ps1')
$root = Split-Path $PSScriptRoot -Parent
$out = Join-Path $root 'target/gpu-shared'
$owner = Join-Path $out 'owner.exe'
$shader = Join-Path $out 'buffer_write.dxil'
$client = Join-Path $out 'shader-client.exe'
Build-VumaGpuProgram -Source (Join-Path $root 'tests/gpu/shared_shader_client.cpp') -Output $client
Build-VumaGpuShader -Source (Join-Path $root 'shaders/buffer_write.hlsl') -Output $shader

Build-VumaGpuProgram -Source (Join-Path $root 'tests/gpu/shared_owner.cpp') -Output $owner
if ($WorkerPath) {
    $worker = (Resolve-Path -LiteralPath $WorkerPath).Path
} else {
    $worker = Join-Path $out 'worker.exe'
    Build-VumaGpuProgram -Source (Join-Path $root 'crates/vuma-d3d12/native/shared_read_worker.cpp') -Output $worker
}

$previousClient = $env:VUMA_SHARED_TEST_CLIENT
$previousShader = $env:VUMA_SHARED_TEST_SHADER
$previousOwner = $env:VUMA_SHARED_OWNER
$previousWorker = $env:VUMA_SHARED_WORKER
$previousDebug = $env:VUMA_REQUIRE_DEBUG_LAYER
$previousCsv = $env:VUMA_SHARED_BENCH_CSV
if ($BenchmarkCsv) { $BenchmarkCsv = [IO.Path]::GetFullPath($BenchmarkCsv) }
if ($ReuseBenchmarkCsv) { $ReuseBenchmarkCsv = [IO.Path]::GetFullPath($ReuseBenchmarkCsv) }
Push-Location $root
try {
    $env:VUMA_SHARED_TEST_CLIENT = $client
    $env:VUMA_SHARED_TEST_SHADER = $shader
    $env:VUMA_SHARED_OWNER = $owner
    $env:VUMA_SHARED_WORKER = $worker
    $env:VUMA_REQUIRE_DEBUG_LAYER = if ($RequireDebugLayer) { '1' } else { $null }
    cargo test --locked -p vuma-d3d12 --lib shared::tests::verifies_buffer_from_independent_d3d12_owner -- --ignored --exact --nocapture
    if ($LASTEXITCODE -ne 0) { throw 'Independent D3D12 owner verification failed.' }
    cargo test --locked -p vuma-d3d12 --lib shared::tests::patches_middle_of_shared_allocation_without_touching_neighbors -- --ignored --exact --nocapture
    if ($LASTEXITCODE -ne 0) { throw 'Shared buffer window verification failed.' }
    cargo test --locked -p vuma-d3d12 --lib shared::tests::patches_three_windows_in_one_hardware_session -- --ignored --exact --nocapture
    if ($LASTEXITCODE -ne 0) { throw 'Shared buffer window session verification failed.' }
    cargo test --locked -p vuma-d3d12 --lib shared::tests::vuma_allocates_shares_and_retires_its_buffer -- --ignored --exact --nocapture
    if ($LASTEXITCODE -ne 0) { throw 'VUMA-owned shared allocation verification failed.' }
    cargo test --locked -p vuma-d3d12 --lib shared::tests::allocation_pool_follows_two_live_gpu_buffers -- --ignored --exact --nocapture
    if ($LASTEXITCODE -ne 0) { throw 'Shared allocation pool verification failed.' }
    cargo test --locked -p vuma-d3d12 --lib shared::tests::owned_buffer_migrates_while_another_process_uses_memory -- --ignored --exact --nocapture
    if ($LASTEXITCODE -ne 0) { throw 'Owned shared buffer migration verification failed.' }
    cargo test --locked -p vuma-d3d12 --lib shared::tests::persistent_buffer_reuses_and_retires_after_fenced_writes -- --ignored --exact --nocapture
    if ($LASTEXITCODE -ne 0) { throw 'Persistent shared buffer verification failed.' }
    cargo test --locked -p vuma-d3d12 --lib shared::tests::placed_heap_plan_counts_overlapping_ranges_once -- --ignored --exact --nocapture
    if ($LASTEXITCODE -ne 0) { throw 'Placed heap planning verification failed.' }
    cargo test --locked -p vuma-d3d12 --lib shared::tests::two_owned_buffers_keep_distinct_data_through_nested_migration -- --ignored --exact --nocapture
    if ($LASTEXITCODE -ne 0) { throw 'Two-buffer migration verification failed.' }
    cargo test --locked -p vuma-d3d12 --lib shared::tests::shader_writes_survive_shared_buffer_eviction -- --ignored --exact --nocapture
    if ($LASTEXITCODE -ne 0) { throw 'Shader shared migration verification failed.' }
    cargo test --locked -p vuma-d3d12 --lib shared::tests::groups_keep_requested_buffers_resident_and_admit_as_a_unit -- --ignored --exact --nocapture
    if ($LASTEXITCODE -ne 0) { throw 'Shared group residency verification failed.' }
    if ($BenchmarkCsv) {
        $env:VUMA_SHARED_BENCH_CSV = $BenchmarkCsv
        cargo test --release --locked -p vuma-d3d12 --lib shared::tests::measures_shared_full_and_partial_write_wall_time -- --ignored --exact --nocapture
        if ($LASTEXITCODE -ne 0) { throw 'Shared transfer baseline failed.' }
    }
    if ($ReuseBenchmarkCsv) {
        $env:VUMA_SHARED_BENCH_CSV = $ReuseBenchmarkCsv
        cargo test --release --locked -p vuma-d3d12 --lib shared::tests::measures_shared_patch_worker_reuse -- --ignored --exact --nocapture
        if ($LASTEXITCODE -ne 0) { throw 'Shared worker reuse benchmark failed.' }
    }
} finally {
    $env:VUMA_SHARED_TEST_CLIENT = $previousClient
    $env:VUMA_SHARED_TEST_SHADER = $previousShader
    $env:VUMA_SHARED_OWNER = $previousOwner
    $env:VUMA_SHARED_WORKER = $previousWorker
    $env:VUMA_REQUIRE_DEBUG_LAYER = $previousDebug
    $env:VUMA_SHARED_BENCH_CSV = $previousCsv
    Pop-Location
}
