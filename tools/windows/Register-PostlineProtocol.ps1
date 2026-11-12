# Registers postline://invite/... for the CURRENT USER only, from this portable ZIP.
# Run again after relocating the Postline directory.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$exe = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot 'Postline.exe') -ErrorAction Stop).Path
$key = 'HKCU:\Software\Classes\postline'

New-Item -Path $key -Force | Out-Null
Set-Item -Path $key -Value 'URL:Postline Invite Protocol'
New-ItemProperty -Path $key -Name 'URL Protocol' -Value '' -PropertyType String -Force | Out-Null

$iconKey = Join-Path $key 'DefaultIcon'
New-Item -Path $iconKey -Force | Out-Null
Set-Item -Path $iconKey -Value ('"{0}",0' -f $exe)

$commandKey = Join-Path $key 'shell\open\command'
New-Item -Path $commandKey -Force | Out-Null
Set-Item -Path $commandKey -Value ('"{0}" "%1"' -f $exe)

Write-Host "Registered postline:// for the current user: $exe"
Write-Host 'Example: Start-Process "postline://invite/Community"'
