# Unregisters postline:// only if it still points to this portable Postline.exe.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$exe = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot 'Postline.exe') -ErrorAction Stop).Path
$key = 'HKCU:\Software\Classes\postline'
$commandKey = Join-Path $key 'shell\open\command'
if (-not (Test-Path -LiteralPath $commandKey)) {
    Write-Host 'No Postline protocol association found for this user.'
    return
}

$currentCommand = (Get-Item -LiteralPath $commandKey).GetValue('')
$ourCommand = '"{0}" "%1"' -f $exe
if ($currentCommand -cne $ourCommand) {
    Write-Warning 'The postline:// association belongs to a different Postline installation; leaving it untouched.'
    return
}
Remove-Item -LiteralPath $key -Recurse -Force
Write-Host 'Removed the current-user postline:// protocol association.'
