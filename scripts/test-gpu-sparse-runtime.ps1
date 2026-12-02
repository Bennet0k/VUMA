# SPDX-License-Identifier: MPL-2.0

param([switch]$RequireDebugLayer, [switch]$RequireSparse, [string]$ReportPath)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'gpu-build.ps1')
$root = Split-Path $PSScriptRoot -Parent
if ($ReportPath) { $ReportPath = [IO.Path]::GetFullPath($ReportPath) }
$worker = Join-Path $root 'target/gpu-sparse-runtime/worker.exe'
Build-VumaGpuProgram -Source (Join-Path $root 'crates/vuma-d3d12/native/sparse_worker.cpp') -Output $worker

Push-Location $root
try {
    $auto = cargo run --quiet --locked -p vuma-cli -- gpu-sparse $worker
    if ($LASTEXITCODE -ne 0) { throw 'Automatic sparse workload failed.' }
    $committed = cargo run --quiet --locked -p vuma-cli -- gpu-sparse $worker --committed
    if ($LASTEXITCODE -ne 0) { throw 'Committed sparse workload control failed.' }
    $reservedOk = ($auto -match 'mode=Reserved \| fences=\[1, 2\]') -and ($auto -match 'allocated_bytes=131072 \| mapping_calls=4 \| bytes_verified=16384')
    $fallbackOk = ($auto -match 'mode=Committed \| fences=\[1, 2\]') -and ($auto -match 'allocated_bytes=524288 \| mapping_calls=0 \| bytes_verified=16384')
    if (!$reservedOk -and ($RequireSparse -or !$fallbackOk)) { throw 'Expected a validated sparse or fallback run.' }
    if (!($committed -match 'mode=Committed \| fences=\[1, 2\]') -or !($committed -match 'allocated_bytes=524288 \| mapping_calls=0 \| bytes_verified=16384')) {
        throw 'Unexpected committed control output.'
    }
    if ($RequireDebugLayer -and (!($auto -match 'debug_layer=enabled') -or !($committed -match 'debug_layer=enabled'))) {
        throw 'The D3D12 debug layer is required.'
    }
    $auto
    $committed
    foreach ($force in @($false, $true)) {
        $arguments = @('run', '--quiet', '--locked', '-p', 'vuma-cli', '--', 'gpu-sparse-session', $worker)
        if ($force) { $arguments += '--committed' }
        $session = cargo @arguments
        $code = $LASTEXITCODE
        $reserved = ($session -match 'mode=Reserved \| fence=4') -and
            ($session -match 'allocated_bytes=131072 \| mapping_calls=8 \| bytes_verified=32768')
        $fallback = ($session -match 'mode=Committed \| fence=4') -and
            ($session -match 'allocated_bytes=786432 \| mapping_calls=0 \| bytes_verified=32768')
        if ($code -ne 0 -or ($force -and !$fallback) -or
            (!$force -and !$reserved -and ($RequireSparse -or !$fallback)) -or
            ($RequireDebugLayer -and !($session -match 'debug_layer=enabled'))) {
            throw 'Sparse pool session failed verification.'
        }
        $session
    }
    if ($ReportPath) {
        $json = cargo run --quiet --locked -p vuma-cli -- gpu-sparse-session $worker --json
        if ($LASTEXITCODE -ne 0) { throw 'Sparse capture failed.' }
        $capture = $json | ConvertFrom-Json
        if ($capture.schema -ne 1 -or $capture.mode -ne 'hardware-sparse' -or
            !$capture.correct -or $capture.stages.Count -ne 4 -or
            ($RequireSparse -and $capture.allocation -ne 'reserved') -or
            ($RequireDebugLayer -and !$capture.debug_layer)) {
            throw 'Sparse capture did not pass validation.'
        }
        [IO.File]::WriteAllText($ReportPath, ($json -join "`n"))
    }
} finally { Pop-Location }
