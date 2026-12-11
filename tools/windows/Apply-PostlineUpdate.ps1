# Invoked by the installed Postline executable, not by the downloaded package.
[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][ValidateSet('Prepare','Install')][string]$Mode,
    [Parameter(Mandatory=$true)][string]$Stage,
    [Parameter(Mandatory=$true)][string]$Executable,
    [Parameter(Mandatory=$true)][ValidatePattern('^[0-9][A-Za-z0-9.+-]{0,127}$')][string]$Version,
    [int]$ParentPid = 0
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$Stage = [IO.Path]::GetFullPath($Stage)
$Executable = [IO.Path]::GetFullPath($Executable)
$root = [IO.Path]::GetDirectoryName($Executable)
$staged = Join-Path $Stage 'Postline.exe'
$backup = Join-Path $Stage 'previous.exe'
$hashPath = Join-Path $Stage 'verified-exe.sha256'
$parentExited = $false

function Get-PostlineSha256([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    try {
        $sha256 = [Security.Cryptography.SHA256]::Create()
        try {
            return [BitConverter]::ToString($sha256.ComputeHash($stream)).Replace('-', '')
        } finally { $sha256.Dispose() }
    } finally { $stream.Dispose() }
}

function Verify-FileVersion([string]$Path) {
    $info = New-Object System.Diagnostics.ProcessStartInfo
    $info.FileName = $Path
    $info.Arguments = '--version'
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $process = [Diagnostics.Process]::Start($info)
    try {
        $output = $process.StandardOutput.ReadToEndAsync()
        if (-not $process.WaitForExit(15000)) {
            $process.Kill()
            throw 'The downloaded executable did not respond to --version.'
        }
        if ($process.ExitCode -ne 0 -or $output.GetAwaiter().GetResult().Trim() -cne $Version) {
            throw 'The downloaded executable has an unexpected version.'
        }
    } finally { $process.Dispose() }
}

try {
    if ([IO.Path]::GetFileName($Executable) -cne 'Postline.exe' -or
        [IO.Path]::GetDirectoryName($Stage) -ine $root -or
        -not ([IO.Path]::GetFileName($Stage).StartsWith('.postline-update-')) -or
        -not (Test-Path -LiteralPath (Join-Path $root 'postline-portable-v1') -PathType Leaf)) {
        throw 'Not an updater-enabled portable installation.'
    }
    if ($Mode -eq 'Prepare') {
        $archive = Join-Path $Stage 'package.zip'
        $sidecar = Join-Path $Stage 'package.sha256'
        $name = "Postline-$Version-windows-x64.zip"
        $line = [IO.File]::ReadAllText($sidecar).Trim()
        $pattern = '^([0-9a-fA-F]{64})[ \t]+\*?' + [regex]::Escape($name) + '$'
        $match = [regex]::Match($line, $pattern)
        if (-not $match.Success) { throw 'Invalid release checksum format.' }
        $expected = $match.Groups[1].Value
        if ((Get-PostlineSha256 $archive) -ine $expected) { throw 'Release checksum mismatch.' }
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $zip = [IO.Compression.ZipFile]::OpenRead($archive)
        try {
            # Never extract arbitrary paths. Copy exactly one known executable.
            $entries = @($zip.Entries | Where-Object { $_.FullName.Replace('\', '/') -ceq "Postline-$Version-windows-x64/Postline.exe" })
            if ($entries.Count -ne 1 -or $entries[0].Length -le 0 -or $entries[0].Length -gt 1073741824) { throw 'Invalid release executable entry.' }
            $inputStream = $entries[0].Open()
            try {
                $outputStream = [IO.File]::Open($staged, [IO.FileMode]::CreateNew)
                try {
                    $buffer = New-Object byte[] 65536
                    $total = 0L
                    while (($count = $inputStream.Read($buffer, 0, $buffer.Length)) -gt 0) {
                        $total += $count
                        if ($total -gt $entries[0].Length) { throw 'Unexpected extracted size.' }
                        $outputStream.Write($buffer, 0, $count)
                    }
                    if ($total -ne $entries[0].Length) { throw 'Incomplete executable.' }
                } finally { $outputStream.Dispose() }
            } finally { $inputStream.Dispose() }
        } finally { $zip.Dispose() }
        Verify-FileVersion $staged
        [IO.File]::WriteAllText($hashPath, (Get-PostlineSha256 $staged))
        Remove-Item -LiteralPath $archive,$sidecar -Force
        exit 0
    }
    if ($ParentPid -le 0) { throw 'Missing original process ID.' }
    $parent = Get-Process -Id $ParentPid -ErrorAction SilentlyContinue
    if ($null -ne $parent) {
        if ($parent.Path -ine $Executable) { throw 'Original process does not match Postline.' }
        if (-not $parent.WaitForExit(60000)) { throw 'Postline did not exit. No files were replaced.' }
    }
    $parentExited = $true
    if ((Get-PostlineSha256 $staged) -ine [IO.File]::ReadAllText($hashPath).Trim()) { throw 'Staged executable checksum mismatch.' }
    # Same-volume atomic replacement, with old executable retained until restart.
    [IO.File]::Replace($staged, $Executable, $backup)
    Start-Process -FilePath $Executable -WorkingDirectory $root -ErrorAction Stop
    # Keep one previous executable for manual recovery; never touch user data.
    try {
        Move-Item -LiteralPath $backup -Destination (Join-Path $root 'Postline.exe.previous') -Force
        Remove-Item -LiteralPath $Stage -Recurse -Force
    } catch { Write-Warning "Previous executable retained at $backup or in the installation directory." }
    exit 0
} catch {
    $failure = $_.Exception.Message
    if ($Mode -eq 'Install') {
        if (Test-Path -LiteralPath $backup -PathType Leaf) {
            try {
                if (Test-Path -LiteralPath $Executable -PathType Leaf) {
                    [IO.File]::Replace($backup, $Executable, (Join-Path $Stage 'failed.exe'))
                } else { [IO.File]::Move($backup, $Executable) }
            } catch { $failure += "`nRestore the previous executable manually from $backup." }
        }
        if ($parentExited -and (Test-Path -LiteralPath $Executable -PathType Leaf)) {
            try { Start-Process -FilePath $Executable -WorkingDirectory $root } catch { }
        }
        # Show a native error even after the original UI has exited.
        try {
            Add-Type -AssemblyName System.Windows.Forms
            [void][Windows.Forms.MessageBox]::Show($failure, 'Postline Updater')
        } catch { Write-Warning $failure }
    }
    Write-Error $failure -ErrorAction Continue
    exit 1
}
