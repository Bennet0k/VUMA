# SPDX-License-Identifier: MPL-2.0

# Dot-sourced by hardware test scripts. Repository windows scripts use MSVC x64.
function Build-VumaGpuProgram {
    param(
        [Parameter(Mandatory)][string]$Source,
        [Parameter(Mandatory)][string]$Output,
        [switch]$UnsignaledFenceTest
    )
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
    $install = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (!$install) { throw 'MSVC x64 build tools were not found.' }
    $vcvars = Join-Path $install 'VC/Auxiliary/Build/vcvars64.bat'
    $outDir = Split-Path $Output -Parent
    [void][IO.Directory]::CreateDirectory($outDir)
    Push-Location $outDir
    try {
        $define = if ($UnsignaledFenceTest) { '/DVUMA_TEST_UNSIGNALED_FENCE' } else { '' }
        $filename = Split-Path $Output -Leaf
        $object = [IO.Path]::ChangeExtension($filename, 'obj')
        $compile = 'call "{0}" && cl /nologo /std:c++17 /EHsc /W4 /WX {1} /Fo:"{2}" /Fe:"{3}" "{4}" /link d3d12.lib dxgi.lib' -f $vcvars, $define, $object, $filename, $Source
        cmd.exe /d /c $compile
        if ($LASTEXITCODE -ne 0) { throw "MSVC compilation failed for $Source." }
    } finally { Pop-Location }
}

function Build-VumaGpuShader {
    param([Parameter(Mandatory)][string]$Source, [Parameter(Mandatory)][string]$Output)
    [void][IO.Directory]::CreateDirectory((Split-Path $Output -Parent))
    dxc -WX -T cs_6_0 -E main -Fo $Output $Source
    if ($LASTEXITCODE -ne 0) { throw "DXC compilation failed for $Source." }
}
