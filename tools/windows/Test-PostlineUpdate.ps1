# Windows smoke test of the actual updater preparation script, against the package CI just built.
[CmdletBinding()]
param([Parameter(Mandatory=$true)][string]$Version, [Parameter(Mandatory=$true)][string]$Archive)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
# Expected failures of the child process must be asserted, not thrown by the host.
if (Test-Path Variable:PSNativeCommandUseErrorActionPreference) { $PSNativeCommandUseErrorActionPreference = $false }
$Archive = (Resolve-Path -LiteralPath $Archive).Path
$checksum = "$Archive.sha256"
$helper = Join-Path $PSScriptRoot 'Apply-PostlineUpdate.ps1'
$ps = Join-Path $env:SystemRoot 'System32/WindowsPowerShell/v1.0/powershell.exe'
$root = Join-Path ([IO.Path]::GetTempPath()) ('postline-updater-test-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $root | Out-Null
$exe = Join-Path $root 'Postline.exe'
[IO.File]::WriteAllText($exe, 'unchanged original')
[IO.File]::WriteAllText((Join-Path $root 'postline-portable-v1'), '1')
$original = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash
function New-Stage([string]$Name) {
    $path = Join-Path $root ".postline-update-$Name"
    New-Item -ItemType Directory -Path $path | Out-Null
    return $path
}
function Invoke-Prepare([string]$Path) {
    & $ps -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $helper -Mode Prepare -Stage $Path -Executable $exe -Version $Version | Out-Host
    return $LASTEXITCODE
}
try {
    $valid = New-Stage 'valid'
    Copy-Item -LiteralPath $Archive -Destination (Join-Path $valid 'package.zip')
    Copy-Item -LiteralPath $checksum -Destination (Join-Path $valid 'package.sha256')
    if ((Invoke-Prepare $valid) -ne 0) { throw 'Valid release preparation failed.' }
    if (-not (Test-Path -LiteralPath (Join-Path $valid 'Postline.exe') -PathType Leaf)) { throw 'Missing staged executable.' }
    if (-not (Test-Path -LiteralPath (Join-Path $valid 'verified-exe.sha256') -PathType Leaf)) { throw 'Missing verified executable checksum.' }

    $bad = New-Stage 'bad-checksum'
    [IO.File]::WriteAllText((Join-Path $bad 'package.zip'), 'tampered package')
    Copy-Item -LiteralPath $checksum -Destination (Join-Path $bad 'package.sha256')
    if ((Invoke-Prepare $bad) -eq 0 -or (Test-Path -LiteralPath (Join-Path $bad 'Postline.exe'))) { throw 'Accepted tampered package.' }

    $wrong = New-Stage 'bad-entry'
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $wrongArchive = Join-Path $wrong 'package.zip'
    $zip = [IO.Compression.ZipFile]::Open($wrongArchive, [IO.Compression.ZipArchiveMode]::Create)
    try { [void]$zip.CreateEntry('../Postline.exe') } finally { $zip.Dispose() }
    $hash = (Get-FileHash -LiteralPath $wrongArchive -Algorithm SHA256).Hash
    [IO.File]::WriteAllText((Join-Path $wrong 'package.sha256'), "$hash  Postline-$Version-windows-x64.zip")
    if ((Invoke-Prepare $wrong) -eq 0 -or (Test-Path -LiteralPath (Join-Path $wrong 'Postline.exe'))) { throw 'Accepted invalid archive entry.' }
    if ((Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash -cne $original) { throw 'Preparation modified the installed executable.' }
    Write-Host 'Updater preparation smoke tests passed (valid package, bad checksum, wrong path).'
} finally { Remove-Item -LiteralPath $root -Recurse -Force }

# Negative cases intentionally leave LASTEXITCODE nonzero. Report success
# only after all assertions and cleanup have completed without errors.
exit 0
