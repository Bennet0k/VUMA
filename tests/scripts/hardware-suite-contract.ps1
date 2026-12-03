# SPDX-License-Identifier: MPL-2.0

$ErrorActionPreference = 'Stop'
$root = Join-Path ([IO.Path]::GetTempPath()) "vuma-suite-test-$([Guid]::NewGuid().ToString('N'))"
$scripts = Join-Path $root 'scripts'
$results = Join-Path $root 'target/hardware-suite'
[void][IO.Directory]::CreateDirectory($scripts)

function Assert-Equal($Actual, $Expected, [string]$Label) {
    if ($Actual -ne $Expected) { throw "${Label}: expected '$Expected', got '$Actual'." }
}

function Get-CimInstance($ClassName) {
    Assert-Equal $ClassName 'Win32_VideoController' 'WMI class'
    [pscustomobject]@{ Name = 'Mock Radeon'; DriverVersion = '1.2.3'; PNPDeviceID = 'PCI\VEN_1002&DEV_73DF' }
}

function Assert-Rejected([scriptblock]$Run, [string]$Message) {
    try {
        & $Run
        throw 'Expected the suite to reject the adapter.'
    } catch {
        if ($_.Exception.Message -notlike "*$Message*") { throw }
    }
    if (Test-Path -LiteralPath $results) { throw 'Preflight failure launched the suite.' }
}

$previousIndex = $env:VUMA_D3D12_ADAPTER_INDEX
$previousMode = $env:VUMA_MOCK_ADAPTERS
try {
    Copy-Item (Join-Path $PSScriptRoot '../../scripts/test-hardware-suite.ps1') $scripts
    $suite = Join-Path $scripts 'test-hardware-suite.ps1'
    @'
param([switch]$ListAdapters)
if (!$ListAdapters) { exit 1 }
if ($env:VUMA_MOCK_ADAPTERS -eq 'probe-error') { exit 9 }
'index=0 | vendor=0x10DE | device=0x2184 | d3d12=supported | Mock GTX'
'index=1 | vendor=0x1002 | device=0x73DF | d3d12=supported | Mock Radeon'
'index=2 | vendor=0x8086 | device=0x56A0 | d3d12=unavailable | Mock Arc'
if ($env:VUMA_MOCK_ADAPTERS -eq 'duplicate') {
    'index=1 | vendor=0x1002 | device=0x73DF | d3d12=supported | Ambiguous entry'
}
'@ | Set-Content (Join-Path $scripts 'test-gpu.ps1')

    $names = 'runtime', 'sparse-runtime', 'residency', 'adaptive', 'queues', 'adapter', 'texture', 'dirty-copy', 'shared'
    foreach ($name in $names) {
        @'
param([switch]$RequireDebugLayer, [switch]$RequireSparse, [switch]$Stress)
if ($env:VUMA_D3D12_ADAPTER_INDEX -ne '1' -or !$RequireDebugLayer) { exit 8 }
if ($env:VUMA_MOCK_ADAPTERS -eq 'test-error' -and $Stress) { exit 7 }
'@ | Set-Content (Join-Path $scripts "test-gpu-$name.ps1")
    }

    $env:VUMA_D3D12_ADAPTER_INDEX = '9'
    $env:VUMA_MOCK_ADAPTERS = 'normal'
    Assert-Rejected { & $suite -ExpectedVendor AMD } 'explicit -AdapterIndex'
    Assert-Rejected { & $suite -AdapterIndex 0 -ExpectedVendor AMD } 'expected AMD'
    Assert-Rejected { & $suite -AdapterIndex 2 -ExpectedVendor Intel } 'does not support D3D12'
    Assert-Rejected { & $suite -AdapterIndex 3 -ExpectedVendor AMD } 'exactly one DXGI adapter'
    $env:VUMA_MOCK_ADAPTERS = 'duplicate'
    Assert-Rejected { & $suite -AdapterIndex 1 -ExpectedVendor AMD } 'exactly one DXGI adapter'
    $env:VUMA_MOCK_ADAPTERS = 'probe-error'
    Assert-Rejected { & $suite -AdapterIndex 1 -ExpectedVendor AMD } 'could not enumerate DXGI adapters'

    $env:VUMA_MOCK_ADAPTERS = 'normal'
    & $suite -AdapterIndex 1 -ExpectedVendor AMD -RequireSparse
    $reportPath = (Get-ChildItem -LiteralPath $results -Filter report.json -Recurse).FullName
    $report = Get-Content -LiteralPath $reportPath -Raw | ConvertFrom-Json
    Assert-Equal $report.expected_vendor 'AMD' 'Expected vendor'
    Assert-Equal $report.selected_dxgi_adapter.index 1 'Selected index'
    Assert-Equal $report.selected_dxgi_adapter.vendor_id '0x1002' 'Selected vendor'
    Assert-Equal $report.selected_dxgi_adapter.device_id '0x73DF' 'Selected device'
    Assert-Equal $report.selected_dxgi_adapter.name 'Mock Radeon' 'Selected adapter name'
    Assert-Equal $report.adapters[0].DriverVersion '1.2.3' 'Driver inventory'
    Assert-Equal $report.results.Count 9 'Hardware check count'
    Assert-Equal @($report.results | Where-Object status -eq 'passed').Count 9 'Passed checks'
    $csv = Import-Csv (Join-Path (Split-Path $reportPath -Parent) 'timings.csv')
    Assert-Equal $csv.Count 9 'CSV rows'
    Assert-Equal $csv[0].check 'test-gpu-runtime' 'CSV workload'
    Assert-Equal $csv[0].status 'passed' 'CSV status'
    Assert-Equal $env:VUMA_D3D12_ADAPTER_INDEX '9' 'Caller adapter restored after success'

    $env:VUMA_MOCK_ADAPTERS = 'test-error'
    try {
        & $suite -AdapterIndex 1 -ExpectedVendor AMD
        throw 'Expected a failing child to fail the suite.'
    } catch {
        if ($_.Exception.Message -notlike '*One or more hardware checks failed*') { throw }
    }
    $failedPaths = @(Get-ChildItem -LiteralPath $results -Filter report.json -Recurse | Where-Object FullName -ne $reportPath)
    Assert-Equal $failedPaths.Count 1 'Failed run retained'
    $failed = Get-Content -LiteralPath $failedPaths[0].FullName -Raw | ConvertFrom-Json
    $failure = $failed.results | Where-Object status -eq 'failed'
    Assert-Equal $failure.check 'test-gpu-queues' 'Failed workload'
    Assert-Equal $failure.exit_code 7 'Failed child exit code'
    $failedCsv = (Import-Csv (Join-Path $failedPaths[0].DirectoryName 'timings.csv')) | Where-Object status -eq 'failed'
    Assert-Equal $failedCsv.check 'test-gpu-queues' 'CSV preserves failed workload'
    Assert-Equal $env:VUMA_D3D12_ADAPTER_INDEX '9' 'Caller adapter restored after failure'
    Write-Output 'Hardware suite contract passed (mocked GPU tools; no hardware tested).'
} finally {
    $env:VUMA_D3D12_ADAPTER_INDEX = $previousIndex
    $env:VUMA_MOCK_ADAPTERS = $previousMode
    Remove-Item -LiteralPath $root -Recurse -Force
}
