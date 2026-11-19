[CmdletBinding()]
param([string]$Tag)

$ErrorActionPreference = 'Stop'
$manifest = Join-Path $PSScriptRoot '../../Cargo.toml'
$output = & cargo metadata --manifest-path $manifest --no-deps --format-version 1 --locked
if ($LASTEXITCODE -ne 0) {
    throw "cargo metadata failed with exit code $LASTEXITCODE"
}

$metadata = $output | ConvertFrom-Json
$desktop = @($metadata.packages | Where-Object { $_.name -eq 'postline-desktop' })
if ($desktop.Count -ne 1) {
    throw 'Could not locate the Postline desktop package in Cargo metadata.'
}

$version = $desktop[0].version
if ($Tag -and $Tag -cne "v$version") {
    throw "Tag '$Tag' does not match the Cargo version. Expected 'v$version'."
}
$version
