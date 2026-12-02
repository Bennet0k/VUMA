# SPDX-License-Identifier: MPL-2.0

param([switch]$RequireDebugLayer)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'gpu-build.ps1')
$root = Split-Path $PSScriptRoot -Parent
$out = Join-Path $root 'target/gpu-runtime'
$worker = Join-Path $out 'vuma-d3d12-worker.exe'
$timeoutWorker = Join-Path $out 'vuma-d3d12-timeout-test.exe'
$shader = Join-Path $out 'buffer_write.dxil'
$source = Join-Path $root 'crates/vuma-d3d12/native/worker.cpp'
Build-VumaGpuShader -Source (Join-Path $root 'shaders/buffer_write.hlsl') -Output $shader
Build-VumaGpuProgram -Source $source -Output $worker
Build-VumaGpuProgram -Source $source -Output $timeoutWorker -UnsignaledFenceTest

Push-Location $root
try {
    cargo build --quiet --locked -p vuma-cli
    if ($LASTEXITCODE -ne 0) { throw 'Rust CLI build failed.' }

    # Capture streams separately so an expected stderr line does not become a PowerShell error.
    # Run through Cargo so this script also supports a customized Cargo target directory.
    $timeoutStdout = Join-Path $out 'timeout.stdout.txt'
    $timeoutStderr = Join-Path $out 'timeout.stderr.txt'
    $process = Start-Process cargo -ArgumentList @('run', '--quiet', '--locked', '-p', 'vuma-cli', '--', 'gpu-workload', ('"{0}"' -f $timeoutWorker), ('"{0}"' -f $shader)) -RedirectStandardOutput $timeoutStdout -RedirectStandardError $timeoutStderr -WindowStyle Hidden -PassThru -Wait
    if ($process.ExitCode -eq 0 -or (Get-Item $timeoutStdout).Length -ne 0 -or
        (Get-Content $timeoutStderr -Raw) -notmatch 'D3D12 fence timed out; terminating isolated worker') {
        throw 'Expected an unsignaled-fence failure without completed output.'
    }
    Write-Output 'PASS | unsignaled hardware fence rejected without completed output'

    $report = cargo run --quiet --locked -p vuma-cli -- gpu-workload $worker $shader
    if ($LASTEXITCODE -ne 0) { throw 'Rust hardware workload failed.' }
    if ($RequireDebugLayer -and !($report -match 'debug_layer=enabled')) {
        throw 'The D3D12 debug layer is required for this run.'
    }
    $report
} finally { Pop-Location }
