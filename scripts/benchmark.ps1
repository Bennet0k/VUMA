param(
    [ValidateRange(1, 1000000)][int]$Iterations = 200,
    [switch]$Raw
)
$ErrorActionPreference = 'Stop'
Push-Location (Join-Path $PSScriptRoot '..')
try {
    $benchmarkArgs = @($Iterations)
    if ($Raw) { $benchmarkArgs += '--raw' }
    cargo run --quiet --locked --release -p vuma-benchmark -- @benchmarkArgs
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} finally { Pop-Location }
