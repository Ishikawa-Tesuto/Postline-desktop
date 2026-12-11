# GUI-subsystem applications must be waited on explicitly, with stdout redirected.
function Invoke-PostlineCheck {
    param(
        [Parameter(Mandatory=$true)][string]$Executable,
        [Parameter(Mandatory=$true)][ValidateSet('Version','Media')][string]$Check,
        [string]$MediaPath
    )
    $info = New-Object System.Diagnostics.ProcessStartInfo
    $info.FileName = (Resolve-Path -LiteralPath $Executable).Path
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    if ($Check -eq 'Version') { $info.Arguments = '--version' }
    else { $info.Arguments = '--check-media "' + (Resolve-Path -LiteralPath $MediaPath).Path + '"' }
    $process = [Diagnostics.Process]::Start($info)
    try {
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        if (-not $process.WaitForExit(60000)) {
            $process.Kill()
            throw "Postline $Check check timed out."
        }
        if ($process.ExitCode -ne 0) {
            throw "Postline $Check check failed ($($process.ExitCode)): $($stderr.GetAwaiter().GetResult())"
        }
        if ($Check -eq 'Version') { $stdout.GetAwaiter().GetResult().Trim() }
    } finally { $process.Dispose() }
}

function Assert-PostlineGuiSubsystem([string]$Executable) {
    $stream = [IO.File]::OpenRead((Resolve-Path -LiteralPath $Executable).Path)
    $reader = New-Object IO.BinaryReader($stream)
    try {
        if ($reader.ReadUInt16() -ne 0x5a4d) { throw 'Missing MZ header.' }
        $stream.Position = 0x3c
        $pe = $reader.ReadUInt32()
        $stream.Position = $pe
        if ($reader.ReadUInt32() -ne 0x4550) { throw 'Missing PE header.' }
        $stream.Position = $pe + 24
        if ($reader.ReadUInt16() -ne 0x20b) { throw 'Expected a PE32+ executable.' }
        $stream.Position = $pe + 24 + 68
        if ($reader.ReadUInt16() -ne 2) { throw 'Postline must use IMAGE_SUBSYSTEM_WINDOWS_GUI.' }
    } finally { $reader.Dispose() }
}
