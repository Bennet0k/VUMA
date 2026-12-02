# SPDX-License-Identifier: MPL-2.0

param(
    [ValidateRange(1, 1000000)][int]$Iterations = 200,
    [switch]$Raw,
    [switch]$Dirty
)
$ErrorActionPreference = 'Stop'
Push-Location (Join-Path $PSScriptRoot '..')
try {
    $benchmarkArgs = @($Iterations)
    if ($Dirty) { $benchmarkArgs = @('dirty') + $benchmarkArgs }
    if ($Raw) { $benchmarkArgs += '--raw' }
    cargo run --quiet --locked --release -p vuma-benchmark -- @benchmarkArgs
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} finally { Pop-Location }
