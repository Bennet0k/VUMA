# SPDX-License-Identifier: MPL-2.0

$ErrorActionPreference = 'Stop'
$system = Get-CimInstance Win32_OperatingSystem
$cpu = Get-CimInstance Win32_Processor
$video = Get-CimInstance Win32_VideoController
$sdk = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits/10/Include'
[pscustomobject]@{
    OS = $system.Caption
    Build = $system.BuildNumber
    CPU = @($cpu.Name)
    Adapters = @($video | Select-Object Name, DriverVersion)
    WindowsSDK = @(Get-ChildItem -LiteralPath $sdk -Directory -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Name)
    DXC = (Get-Command dxc -ErrorAction SilentlyContinue).Source
} | ConvertTo-Json -Depth 4
