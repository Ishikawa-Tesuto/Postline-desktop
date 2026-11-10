# Run in native PowerShell on Windows with Rust MSVC toolchain and Windows SDK.
param([string]$Version = "0.1.0-alpha.1")
$ErrorActionPreference = 'Stop'
$Root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Push-Location $Root
try {
    cargo build --release --locked -p postline-desktop
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
    $Target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root 'target' }
    $Binary = Join-Path $Target 'release\postline-desktop.exe'
    if (!(Test-Path $Binary)) { throw "Missing release binary: $Binary" }
    $Arch = $env:PROCESSOR_ARCHITECTURE.ToLowerInvariant()
    if ($Arch -eq 'amd64') { $Arch = 'x86_64' }
    $Name = "Postline-$Version-windows-$Arch"
    $Dist = Join-Path $Root 'dist'
    $Staging = Join-Path $Dist $Name
    New-Item -ItemType Directory -Force $Staging | Out-Null
    Copy-Item $Binary (Join-Path $Staging 'Postline.exe') -Force
    Copy-Item (Join-Path $Root 'desktop\assets\postline.ico') (Join-Path $Staging 'postline.ico') -Force
    @"
Postline Windows portable alpha
Run: Postline.exe
This is a portable ZIP, not an installer. Windows may show a SmartScreen
warning for an unsigned binary. Verify binaries before distributing.
"@ | Set-Content -Path (Join-Path $Staging 'README.txt') -Encoding utf8
    $Archive = Join-Path $Dist "$Name.zip"
    if (Test-Path $Archive) { Remove-Item $Archive -Force }
    Compress-Archive -Path $Staging -DestinationPath $Archive
    Get-FileHash -Algorithm SHA256 $Archive | ForEach-Object {
        "$($_.Hash.ToLowerInvariant())  $Name.zip" | Set-Content -Path "$Archive.sha256" -Encoding ascii
    }
    Write-Output "Packaged: $Archive"
} finally {
    Pop-Location
}
