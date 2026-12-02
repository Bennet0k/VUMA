# SPDX-License-Identifier: MPL-2.0

param(
    [ValidateRange(1, 50)][int]$Passes = 1,
    [switch]$RequireSparse,
    [ValidateRange(0, 65535)][int]$AdapterIndex
)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$runId = [Guid]::NewGuid().ToString('N')
$out = Join-Path $root "target/hardware-suite/$runId"
[void][IO.Directory]::CreateDirectory($out)
$engine = (Get-Process -Id $PID).Path
$scripts = @(
    'test-gpu-runtime',
    'test-gpu-sparse-runtime',
    'test-gpu-residency',
    'test-gpu-adaptive',
    'test-gpu-queues',
    'test-gpu-adapter',
    'test-gpu-texture',
    'test-gpu-dirty-copy',
    'test-gpu-shared'
)
$adapterSelection = 'VUMA_D3D12_ADAPTER_INDEX'
$previousAdapter = [Environment]::GetEnvironmentVariable($adapterSelection, 'Process')
$overrideAdapter = $PSBoundParameters.ContainsKey('AdapterIndex')
$selectedAdapter = if ($overrideAdapter) { [string]$AdapterIndex } else { $previousAdapter }
$results = @()
for ($pass = 1; $pass -le $Passes; $pass++) {
    foreach ($name in $scripts) {
        $script = Join-Path $PSScriptRoot "$name.ps1"
        $log = Join-Path $out "$pass-$name.log"
        $arguments = @('-NoProfile', '-NonInteractive', '-File', $script, '-RequireDebugLayer')
        if ($RequireSparse -and $name -eq 'test-gpu-sparse-runtime') {
            $arguments += '-RequireSparse'
        }
        if ($name -eq 'test-gpu-queues') { $arguments += '-Stress' }
        $stopwatch = [Diagnostics.Stopwatch]::StartNew()
        $previousErrorPreference = $ErrorActionPreference
        try {
            $ErrorActionPreference = 'Continue'
            $PSNativeCommandUseErrorActionPreference = $false
            if ($overrideAdapter) { [Environment]::SetEnvironmentVariable($adapterSelection, $selectedAdapter, 'Process') }
            & $engine @arguments *> $log
            $code = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $previousErrorPreference
            if ($overrideAdapter) { [Environment]::SetEnvironmentVariable($adapterSelection, $previousAdapter, 'Process') }
            $stopwatch.Stop()
        }
        $status = if ($code -eq 0) { 'passed' } else { 'failed' }
        $results += [pscustomobject]@{
            pass = $pass
            check = $name
            status = $status
            exit_code = $code
            elapsed_ms = $stopwatch.ElapsedMilliseconds
            log = Split-Path $log -Leaf
        }
        Write-Output "Pass $pass | $name | $status"
    }
}

$report = [pscustomobject]@{
    schema = 1
    debug_layer_required = $true
    sparse_required = [bool]$RequireSparse
    passes = $Passes
    requested_dxgi_index = $selectedAdapter
    adapters = @(Get-CimInstance Win32_VideoController | Select-Object Name, DriverVersion)
    results = $results
}
$reportPath = Join-Path $out 'report.json'
[IO.File]::WriteAllText($reportPath, ($report | ConvertTo-Json -Depth 6))
Write-Output "Hardware report $reportPath"
if ($results.status -contains 'failed') { throw 'One or more hardware checks failed. See the saved logs.' }
