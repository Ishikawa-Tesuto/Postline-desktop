# Windows smoke test of the actual updater preparation script, against the package CI just built.
[CmdletBinding()]
param([Parameter(Mandatory=$true)][string]$Version, [Parameter(Mandatory=$true)][string]$Archive)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
# The helper runs in an isolated Windows PowerShell process. Its expected
# nonzero exit codes must never become the smoke test host's LASTEXITCODE.
if ($Version -notmatch '\A[0-9A-Za-z.+-]+\z') { throw 'Invalid version argument.' }
Write-Host 'Updater smoke tests v2 (isolated child processes).'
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
    $info = New-Object System.Diagnostics.ProcessStartInfo
    $info.FileName = $ps
    # Windows file names cannot contain quotes; these are absolute file/dir paths
    # without trailing separators. Version is restricted to safe ASCII above.
    $info.Arguments = '-NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "{0}" -Mode Prepare -Stage "{1}" -Executable "{2}" -Version "{3}"' -f $helper, $Path, $exe, $Version
    # Build the default module path for Windows PowerShell, not the PowerShell 7 host.
    $info.EnvironmentVariables.Remove('PSModulePath')
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $process = [Diagnostics.Process]::Start($info)
    try {
        # Read both pipes concurrently so a full stderr pipe cannot deadlock CI.
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        if (-not $process.WaitForExit(120000)) {
            $process.Kill()
            $process.WaitForExit()
            throw 'Updater preparation timed out.'
        }
        return [pscustomobject]@{
            ExitCode = $process.ExitCode
            StdOut = $stdout.GetAwaiter().GetResult()
            StdErr = $stderr.GetAwaiter().GetResult()
        }
    } finally { $process.Dispose() }
}
function Assert-PrepareRejected([string]$Path, [string]$ExpectedError) {
    $result = Invoke-Prepare $Path
    if ($result.ExitCode -ne 1 -or
        -not $result.StdErr.Contains($ExpectedError) -or
        (Test-Path -LiteralPath (Join-Path $Path 'Postline.exe')) -or
        (Test-Path -LiteralPath (Join-Path $Path 'verified-exe.sha256'))) {
        throw "Unexpected rejection result (exit $($result.ExitCode)): $($result.StdErr) $($result.StdOut)"
    }
    Write-Host "PASS: rejected as expected: $ExpectedError"
}
try {
    $valid = New-Stage 'valid'
    Copy-Item -LiteralPath $Archive -Destination (Join-Path $valid 'package.zip')
    Copy-Item -LiteralPath $checksum -Destination (Join-Path $valid 'package.sha256')
    $result = Invoke-Prepare $valid
    if ($result.ExitCode -ne 0) { throw "Valid release preparation failed (exit $($result.ExitCode)): $($result.StdErr) $($result.StdOut)" }
    if (-not (Test-Path -LiteralPath (Join-Path $valid 'Postline.exe') -PathType Leaf)) { throw 'Missing staged executable.' }
    $stagedHash = Join-Path $valid 'verified-exe.sha256'
    if (-not (Test-Path -LiteralPath $stagedHash -PathType Leaf)) { throw 'Missing verified executable checksum.' }
    $expectedHash = (Get-FileHash -LiteralPath (Join-Path $valid 'Postline.exe') -Algorithm SHA256).Hash
    if ([IO.File]::ReadAllText($stagedHash).Trim() -ine $expectedHash) { throw 'Staged executable checksum is incorrect.' }

    $bad = New-Stage 'bad-checksum'
    [IO.File]::WriteAllText((Join-Path $bad 'package.zip'), 'tampered package')
    Copy-Item -LiteralPath $checksum -Destination (Join-Path $bad 'package.sha256')
    Assert-PrepareRejected $bad 'Release checksum mismatch.'

    $wrong = New-Stage 'bad-entry'
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $wrongArchive = Join-Path $wrong 'package.zip'
    $zip = [IO.Compression.ZipFile]::Open($wrongArchive, [IO.Compression.ZipArchiveMode]::Create)
    try { [void]$zip.CreateEntry('../Postline.exe') } finally { $zip.Dispose() }
    $hash = (Get-FileHash -LiteralPath $wrongArchive -Algorithm SHA256).Hash
    [IO.File]::WriteAllText((Join-Path $wrong 'package.sha256'), "$hash  Postline-$Version-windows-x64.zip")
    Assert-PrepareRejected $wrong 'Invalid release executable entry.'
    if ((Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash -cne $original) { throw 'Preparation modified the installed executable.' }
} finally { Remove-Item -LiteralPath $root -Recurse -Force }

# Report success only after every assertion and cleanup have succeeded.
Write-Host 'Updater preparation smoke tests passed (valid package, bad checksum, wrong path). [v2]'
exit 0
