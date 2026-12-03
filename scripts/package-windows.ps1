# SPDX-License-Identifier: MPL-2.0

param([switch]$RequireDebugLayer)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'gpu-build.ps1')
$root = Split-Path $PSScriptRoot -Parent
$out = Join-Path $root "target/windows-package/$([Guid]::NewGuid().ToString('N'))"
$stage = Join-Path $out 'stage'
$verify = Join-Path $out 'verify'
[void][IO.Directory]::CreateDirectory($stage)

Push-Location $root
try {
    cargo --config 'target.x86_64-pc-windows-msvc.rustflags=["-C","target-feature=+crt-static"]' build --locked --release --target x86_64-pc-windows-msvc -p vuma-cli -p vuma-adapter
    if ($LASTEXITCODE -ne 0) { throw 'Windows x64 release build failed.' }
    $metadata = cargo metadata --locked --format-version 1 --no-deps | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Cannot locate the release executables.' }
    $bin = Join-Path $metadata.target_directory 'x86_64-pc-windows-msvc/release'
    Copy-Item -LiteralPath (Join-Path $bin 'vuma-cli.exe'),(Join-Path $bin 'vuma_adapter.dll'),$(
        Join-Path $root 'crates/vuma-adapter/include/vuma_adapter.h'
    ),(Join-Path $root 'LICENSE') -Destination $stage

    $worker = Join-Path $out 'vuma-d3d12-worker.exe'
    Build-VumaGpuProgram -Source (Join-Path $root 'crates/vuma-d3d12/native/worker.cpp') -Output $worker
    $queueWorker = Join-Path $out 'vuma-d3d12-queue.exe'
    Build-VumaGpuProgram -Source (Join-Path $root 'crates/vuma-d3d12/native/queue_worker.cpp') -Output $queueWorker
    $residencyWorker = Join-Path $out 'vuma-d3d12-residency.exe'
    Build-VumaGpuProgram -Source (Join-Path $root 'crates/vuma-d3d12/native/residency_worker.cpp') -Output $residencyWorker
    $sharedWorker = Join-Path $out 'vuma-d3d12-shared.exe'
    Build-VumaGpuProgram -Source (Join-Path $root 'crates/vuma-d3d12/native/shared_read_worker.cpp') -Output $sharedWorker
    $textureWorker = Join-Path $out 'vuma-d3d12-texture.exe'
    Build-VumaGpuProgram -Source (Join-Path $root 'crates/vuma-d3d12/native/texture_worker.cpp') -Output $textureWorker
    Copy-Item -LiteralPath $worker,$queueWorker,$residencyWorker,$sharedWorker,$textureWorker -Destination $stage
    Build-VumaGpuShader -Source (Join-Path $root 'shaders/buffer_write.hlsl') -Output (Join-Path $stage 'buffer_write.dxil')

    $cliPackage = $metadata.packages | Where-Object { $_.name -eq 'vuma-cli' }
    $version = $cliPackage.version
    $manifest = [pscustomobject]@{
        schema = 1
        version = $version
        target = 'x86_64-pc-windows-msvc'
        files = @(Get-ChildItem -LiteralPath $stage -File | Sort-Object Name | ForEach-Object {
            $imports = @()
            if ($_.Extension -in '.dll','.exe') {
                $imports = @(Get-VumaImportDlls -Binary $_.FullName)
                if (!$imports.Count -or ($imports -match '^(msvcp[0-9]|vcruntime[0-9]|ucrtbase\.|api-ms-win-crt-)')) {
                    throw "Expected a statically linked C runtime in $($_.Name)."
                }
            }
            [pscustomobject]@{
                name = $_.Name
                sha256 = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash
                imports = $imports
            }
        })
    }
    $manifest | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $stage 'manifest.json') -Encoding UTF8
    $archive = Join-Path $out "vuma-$version-windows-x64.zip"
    Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $archive
    Expand-Archive -LiteralPath $archive -DestinationPath $verify
    $files = (Get-Content -LiteralPath (Join-Path $verify 'manifest.json') -Raw | ConvertFrom-Json).files
    foreach ($file in $files) {
        $hash = (Get-FileHash -LiteralPath (Join-Path $verify $file.name) -Algorithm SHA256).Hash
        if ($hash -ne $file.sha256) { throw "Extracted checksum mismatch for $($file.name)." }
    }

    $cli = Join-Path $verify 'vuma-cli.exe'
    $worker = Join-Path $verify 'vuma-d3d12-worker.exe'
    $shader = Join-Path $verify 'buffer_write.dxil'
    & $cli doctor
    if ($LASTEXITCODE -ne 0) { throw 'Packaged CPU workload failed.' }
    $hardware = & $cli gpu-workload $worker $shader
    if ($LASTEXITCODE -ne 0 -or ($RequireDebugLayer -and !($hardware -match 'debug_layer=enabled'))) {
        throw 'Packaged hardware workload failed.'
    }
    $hardware

    $client = Join-Path $out 'adapter-client.exe'
    Build-VumaGpuProgram -Source (Join-Path $root 'tests/gpu/adapter_client.cpp') -Output $client
    $queueWorker = Join-Path $verify 'vuma-d3d12-queue.exe'
    & $client (Join-Path $verify 'vuma_adapter.dll') $worker $shader ([int][bool]$RequireDebugLayer) '-' $queueWorker '-' (Join-Path $verify 'vuma-d3d12-residency.exe') (Join-Path $verify 'vuma-d3d12-shared.exe') (Join-Path $verify 'vuma-d3d12-texture.exe')
    if ($LASTEXITCODE -ne 0) { throw 'Packaged adapter check failed.' }
    & (Join-Path $PSScriptRoot 'test-gpu-shared.ps1') -RequireDebugLayer:$RequireDebugLayer -WorkerPath (Join-Path $verify 'vuma-d3d12-shared.exe')
    Write-Output "Verified local archive $archive"
} finally { Pop-Location }
