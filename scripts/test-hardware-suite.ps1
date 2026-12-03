# SPDX-License-Identifier: MPL-2.0

param(
    [ValidateRange(1, 50)][int]$Passes = 1,
    [switch]$RequireSparse,
    [ValidateRange(0, 65535)][int]$AdapterIndex,
    [ValidateSet('AMD', 'Intel', 'NVIDIA')][string]$ExpectedVendor
)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$engine = (Get-Process -Id $PID).Path
$adapterSelection = 'VUMA_D3D12_ADAPTER_INDEX'
$previousAdapter = [Environment]::GetEnvironmentVariable($adapterSelection, 'Process')
$overrideAdapter = $PSBoundParameters.ContainsKey('AdapterIndex')
$selectedAdapter = if ($overrideAdapter) { [string]$AdapterIndex } else { $previousAdapter }
$adapterInfo = $null
if ($ExpectedVendor) {
    if (!$overrideAdapter) { throw 'ExpectedVendor requires an explicit -AdapterIndex.' }
    $vendors = @{ AMD = '0x1002'; Intel = '0x8086'; NVIDIA = '0x10DE' }
    $probe = Join-Path $PSScriptRoot 'test-gpu.ps1'
    $previousNativePreference = $PSNativeCommandUseErrorActionPreference
    try {
        $PSNativeCommandUseErrorActionPreference = $false
        $probeOutput = & $engine -NoProfile -NonInteractive -File $probe -ListAdapters 2>&1
        if ($LASTEXITCODE -ne 0) {
            throw "Could not enumerate DXGI adapters (exit ${LASTEXITCODE}): $($probeOutput -join [Environment]::NewLine)"
        }
    } finally { $PSNativeCommandUseErrorActionPreference = $previousNativePreference }
    $hits = @(foreach ($line in $probeOutput) {
        if ([string]$line -match '^index=(?<index>[0-9]+) \| vendor=(?<vendor>0x[0-9a-f]{4}) \| device=(?<device>0x[0-9a-f]{4}) \| d3d12=(?<support>supported|unavailable) \| (?<name>.+)$' -and
            $Matches['index'] -eq $selectedAdapter) {
            [pscustomobject]@{
                index = [int]$Matches['index']
                vendor_id = $Matches['vendor']
                device_id = $Matches['device']
                name = $Matches['name'].Trim()
                d3d12_supported = $Matches['support'] -eq 'supported'
            }
        }
    })
    if ($hits.Count -ne 1) { throw "Expected exactly one DXGI adapter at index $selectedAdapter; found $($hits.Count)." }
    $adapterInfo = $hits[0]
    if ($adapterInfo.vendor_id -ne $vendors[$ExpectedVendor]) {
        throw "DXGI index $selectedAdapter is $($adapterInfo.name) ($($adapterInfo.vendor_id)); expected $ExpectedVendor ($($vendors[$ExpectedVendor]))."
    }
    if (!$adapterInfo.d3d12_supported) { throw "DXGI index $selectedAdapter does not support D3D12." }
    Write-Output "DXGI index $selectedAdapter | $($adapterInfo.name) | $($adapterInfo.vendor_id):$($adapterInfo.device_id)"
}

$runId = [Guid]::NewGuid().ToString('N')
$out = Join-Path $root "target/hardware-suite/$runId"
[void][IO.Directory]::CreateDirectory($out)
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
    expected_vendor = if ($ExpectedVendor) { $ExpectedVendor } else { $null }
    selected_dxgi_adapter = $adapterInfo
    adapters = @(Get-CimInstance Win32_VideoController | Select-Object Name, DriverVersion, PNPDeviceID)
    results = $results
}
$reportPath = Join-Path $out 'report.json'
[IO.File]::WriteAllText($reportPath, ($report | ConvertTo-Json -Depth 6))
$timingPath = Join-Path $out 'timings.csv'
$results | Export-Csv -LiteralPath $timingPath -Encoding UTF8
Write-Output "Hardware report $reportPath"
Write-Output "Check timings $timingPath"
if ($results.status -contains 'failed') { throw 'One or more hardware checks failed. See the saved logs.' }
