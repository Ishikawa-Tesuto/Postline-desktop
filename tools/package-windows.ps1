# Run on native Windows (PowerShell 5.1+ or 7) with MSVC Build Tools and Windows 10/11 SDK.
# Builds the client, bundles a portable ZIP, and writes its SHA-256 checksum.
[CmdletBinding()]
param(
    [ValidatePattern('^[0-9][A-Za-z0-9.+-]*$')]
    [string]$Version,
    [ValidateSet('x86_64-pc-windows-msvc')]
    [string]$TargetTriple = 'x86_64-pc-windows-msvc',
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if ($env:OS -ne 'Windows_NT') {
    throw 'Windows packaging must run on Windows with the MSVC toolchain (native machine or GitHub Actions windows-latest).'
}

. (Join-Path $PSScriptRoot 'windows/Invoke-PostlineCheck.ps1')

$Root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path

function Find-Fxc {
    if ($env:GPUI_FXC_PATH -and (Test-Path -LiteralPath $env:GPUI_FXC_PATH -PathType Leaf)) {
        return (Resolve-Path -LiteralPath $env:GPUI_FXC_PATH).Path
    }

    $existing = Get-Command 'fxc.exe' -ErrorAction SilentlyContinue
    if ($existing) { return $existing.Source }

    $programFilesX86 = [Environment]::GetFolderPath('ProgramFilesX86')
    $sdk = Join-Path $programFilesX86 'Windows Kits\10\bin'
    if (Test-Path -LiteralPath $sdk -PathType Container) {
        $versions = Get-ChildItem -LiteralPath $sdk -Directory |
            Sort-Object -Property Name -Descending
        foreach ($versionDir in $versions) {
            $candidate = Join-Path $versionDir.FullName 'x64\fxc.exe'
            if (Test-Path -LiteralPath $candidate -PathType Leaf) {
                return $candidate
            }
        }
    }
    throw 'fxc.exe was not found. Install the Windows 10/11 SDK with the legacy DirectX shader compiler; GPUI 0.2.2 needs fxc.exe for Release shaders.'
}

function Install-Libmpv([string]$Destination) {
    $mpvVersion = '0.42.0'
    $asset = "libmpv-v$mpvVersion-x86_64-w64-mingw32-lgpl.zip"
    $release = "https://github.com/mpv-player/mpv/releases/tag/v$mpvVersion"
    $sha256 = '8e5f77430efc53ef175804ba6618527e3af0448a0dcabf04d3cc72659d1a6fce'
    $download = [IO.Path]::GetTempFileName()
    try {
        Invoke-WebRequest -UseBasicParsing -Uri "https://github.com/mpv-player/mpv/releases/download/v$mpvVersion/$asset" -OutFile $download
        if ((Get-FileHash -LiteralPath $download -Algorithm SHA256).Hash -ine $sha256) {
            throw "SHA-256 mismatch for $asset."
        }

        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $zip = [IO.Compression.ZipFile]::OpenRead($download)
        try {
            foreach ($file in @('libmpv-2.dll', 'LICENSE.LGPL')) {
                $entry = $zip.GetEntry($file)
                if ($null -eq $entry -or $entry.Length -le 0) { throw "$asset is missing $file." }
                [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $Destination $file))
            }
        } finally { $zip.Dispose() }
    } finally { Remove-Item -LiteralPath $download -Force }

    $notice = @"
This package includes upstream libmpv $mpvVersion (Windows x64, LGPLv3).
License: LICENSE.LGPL
Original binary, source and build links: $release
Build recipes: https://github.com/mpv-player/mpv/tree/v$mpvVersion/ci
The libmpv-2.dll beside Postline.exe can be replaced with a compatible build.
"@
    Set-Content -LiteralPath (Join-Path $Destination 'libmpv-NOTICE.txt') -Value $notice -Encoding UTF8
}

Push-Location $Root
try {
    $cargoVersion = & (Join-Path $PSScriptRoot 'windows/Get-PostlineVersion.ps1')
    if ($Version -and $Version -cne $cargoVersion) {
        throw "Expected version '$Version' does not match the Cargo version '$cargoVersion'."
    }

    if (-not $SkipBuild) {
        $env:GPUI_FXC_PATH = Find-Fxc
        Write-Host "GPUI shader compiler: $env:GPUI_FXC_PATH"
        & cargo build --release --locked --target $TargetTriple -p postline-desktop
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
    }

    $targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
    if (-not [IO.Path]::IsPathRooted($targetDir)) { $targetDir = Join-Path $Root $targetDir }
    $binary = Join-Path $targetDir "$TargetTriple\release\postline-desktop.exe"
    if (-not (Test-Path -LiteralPath $binary -PathType Leaf)) {
        throw "Windows Release executable was not found: $binary"
    }
    Assert-PostlineGuiSubsystem $binary
    $builtVersion = Invoke-PostlineCheck -Executable $binary -Check Version
    if ($builtVersion -cne $cargoVersion) {
        throw "Postline.exe did not report the Cargo version '$cargoVersion'. Rebuild the client before packaging."
    }

    $name = "Postline-$cargoVersion-windows-x64"
    $dist = Join-Path $Root 'dist'
    $staging = Join-Path $dist $name
    New-Item -Path $dist -ItemType Directory -Force | Out-Null
    if (Test-Path -LiteralPath $staging) { Remove-Item -LiteralPath $staging -Recurse -Force }
    New-Item -Path $staging -ItemType Directory -Force | Out-Null

    Copy-Item -LiteralPath $binary -Destination (Join-Path $staging 'Postline.exe')
    Install-Libmpv $staging
    Invoke-PostlineCheck -Executable (Join-Path $staging 'Postline.exe') -Check Media -MediaPath (Join-Path $PSScriptRoot 'windows/playback-smoke.mp4')
    [IO.File]::WriteAllText((Join-Path $staging 'postline-portable-v1'), '1')
    Copy-Item -LiteralPath (Join-Path $Root 'desktop\assets\postline.ico') -Destination (Join-Path $staging 'postline.ico')
    Copy-Item -LiteralPath (Join-Path $Root 'tools\windows\Register-PostlineProtocol.ps1') -Destination $staging
    Copy-Item -LiteralPath (Join-Path $Root 'tools\windows\Unregister-PostlineProtocol.ps1') -Destination $staging

    $instructions = @'
Postline — Windows portable alpha (x64)

1. Extract this ZIP to a permanent folder (for example, %LOCALAPPDATA%\Programs\Postline).
2. Run Postline.exe. Keep libmpv-2.dll beside it for video and audio playback.
   No administrator privileges are required.
3. OPTIONAL: To open postline://invite/... links, run in PowerShell from this folder:
      powershell -NoProfile -ExecutionPolicy Bypass -File .\Register-PostlineProtocol.ps1
   Registry changes are made ONLY for the current user (HKCU), not system-wide.
4. If you relocate the Postline folder, register the protocol again from the new folder.
5. To undo the protocol association, run Unregister-PostlineProtocol.ps1
   from the same folder (it only removes the association if it still points here).

This is a PORTABLE test build, not an installer. It is unsigned: Windows SmartScreen
may warn. Do not bypass security warnings for an executable you cannot verify.
This alpha is expected to have incomplete Windows integrations, including native notifications.
For graphics problems, update the GPU driver (GPUI 0.2.2 uses a Windows GPU renderer).
'@
    Set-Content -LiteralPath (Join-Path $staging 'README.txt') -Value $instructions -Encoding UTF8

    $archive = Join-Path $dist "$name.zip"
    if (Test-Path -LiteralPath $archive) { Remove-Item -LiteralPath $archive -Force }
    Compress-Archive -LiteralPath $staging -DestinationPath $archive -CompressionLevel Optimal
    $checksum = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText("$archive.sha256", "$checksum  $name.zip`n", [Text.Encoding]::ASCII)
    Write-Host "Packaged: $archive"
    Write-Host "SHA256:   $checksum"
} finally {
    Pop-Location
}
