# SPDX-License-Identifier: MPL-2.0

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
$install = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (!$install) { throw 'MSVC x64 build tools were not found.' }
$vcvars = Join-Path $install 'VC/Auxiliary/Build/vcvars64.bat'
$out = Join-Path $root 'target/gpu-probe'
[void][IO.Directory]::CreateDirectory($out)
$dxil = Join-Path $out 'buffer_write.dxil'
$source = Join-Path $root 'tests/gpu/buffer_probe.cpp'
$exe = Join-Path $out 'buffer-probe.exe'
dxc -WX -T cs_6_0 -E main -Fo $dxil (Join-Path $root 'shaders/buffer_write.hlsl')
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Push-Location $out
try {
    $compile = 'call "{0}" && cl /nologo /std:c++17 /EHsc /W4 /WX /Fe:buffer-probe.exe "{1}" /link d3d12.lib dxgi.lib' -f $vcvars, $source
    cmd.exe /d /c $compile
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    & $exe $dxil
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} finally { Pop-Location }
