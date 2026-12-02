# SPDX-License-Identifier: MPL-2.0

param(
    [switch]$SmokeTest,
    [string]$Screenshot
)
$ErrorActionPreference = 'Stop'
$root = Join-Path $PSScriptRoot '..'
$monitor = Join-Path $root 'apps/vuma-monitor-desktop/Monitor.ps1'
$cli = Join-Path $root 'Cargo.toml'
$monitorArgs = @('-NoProfile', '-STA', '-File', $monitor, '-Manifest', $cli)
if ($SmokeTest) { $monitorArgs += '-SmokeTest' }
if ($Screenshot) { $monitorArgs += @('-Screenshot', [IO.Path]::GetFullPath($Screenshot)) }
powershell.exe @monitorArgs
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
