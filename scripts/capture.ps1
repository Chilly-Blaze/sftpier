#requires -Version 7.0
param(
    [Parameter(Mandatory)][ValidatePattern('^[^\\/:*?"<>|]+$')][string]$Stage,
    [string]$Binary = 'target/debug/sftpier.exe',
    [ValidateSet(
        'connections','resized','new','new-windows','new-key','password','advanced',
        'probe-ok','probe-key','probe-fail','probe-jump','jump-edit',
        'remote','shared','upload','unknown','remote-new','filter','transfers','edit','conflict',
        'monitor-linux','monitor-windows','monitor-unavailable','terminal-right','terminal-bottom',
        'terminal-search','terminal-zoom','terminal-scroll','terminal-restore'
    )][string]$View = 'connections',
    [int]$Width = 960,
    [string]$FixturePort,
    [switch]$VerifyEdit,
    [switch]$IsolatedEditor,
    [int]$Height = 660
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$destination = Join-Path $root '.verify'
[void][IO.Directory]::CreateDirectory($destination)
$env:TEMP = Join-Path $root '.work\tmp'
$env:TMP = $env:TEMP
[void][IO.Directory]::CreateDirectory($env:TEMP)
$binary = (Resolve-Path -LiteralPath (Join-Path $root $Binary)).Path
& "$PSScriptRoot/check-binary.ps1" -Binary $binary -Verification

. "$PSScriptRoot/verify/window.ps1"
$imageBase = Join-Path $destination "$Stage-$View"
$appArguments = @('--verify-ui')
if ($View -in 'remote','shared','upload','unknown','remote-new','filter','transfers','edit','conflict' -or
    $View.StartsWith('monitor-') -or $View.StartsWith('terminal-')) {
    if (!$FixturePort) { throw 'FixturePort is required for a remote capture.' }
    $appArguments = @('--verify-server', $FixturePort, $View)
    if ($View -in 'edit','conflict') {
        $appArguments[2] = if ($IsolatedEditor) { 'edit-isolated' } else { 'edit' }
    }
    if ($View -eq 'shared') { $appArguments[2] = 'remote' }
}

# verify-ui roots its profiles in the process working directory. A per-run
# directory also avoids stale data when Windows reuses process identifiers.
$work = Join-Path $root '.work'
$run = Join-Path $work "capture-$([Guid]::NewGuid().ToString('N'))"
[void][IO.Directory]::CreateDirectory($run)
$process = $null
$second = $null
$launch = @{
    FilePath = $binary
    WorkingDirectory = $run
    ArgumentList = $appArguments
    PassThru = $true
    WindowStyle = 'Hidden'
}
try {
    $process = Start-Process @launch
    $main = Get-WindowHandle $process.Id 'SftPier.Main'
    # Apply the startup bounds synchronously before sizing the file pane.
    [void][Capture]::ShowWindow($main, 5)
    [void][Capture]::SetWindowPos($main, [IntPtr]::Zero, 64, 64, $Width, $Height, 0x40)
    [void][Capture]::SetForegroundWindow($main)
    if ($View -eq 'shared') {
        $second = Start-Process @launch
        $other = Get-WindowHandle $second.Id 'SftPier.Main'
        [void][Capture]::ShowWindow($other, 5)
        [void][Capture]::SetWindowPos($other, [IntPtr]::Zero, 96, 96, $Width, $Height, 0x40)
        foreach ($window in $main, $other) {
            for ($i=0; $i -lt 100 -and ![Capture]::Tree($window).Contains('已连接'); $i++) {
                Start-Sleep -Milliseconds 100
            }
            if (![Capture]::Tree($window).Contains('已连接')) { throw [Capture]::Tree($window) }
        }
    }
    if ($View -eq 'resized') {
        for ($targetWidth = 880; $targetWidth -ge 660; $targetWidth -= 11) {
            [void][Capture]::SetWindowPos($main, [IntPtr]::Zero, 64, 64, $targetWidth, 495, 0x54)
            Start-Sleep -Milliseconds 20
        }
    }

    $scenario = @{
        Main = $main
        ProcessId = $process.Id
        ImageBase = $imageBase
        View = $View
        FixturePort = $FixturePort
    }
    if ($appArguments[0] -eq '--verify-ui' -and $View -notin 'connections','resized') {
        $base = Join-Path $run ".work/verify-ui-0-$($process.Id)"
        & "$PSScriptRoot/verify/connection.ps1" @scenario -Base $base
    } elseif ($View -in 'edit','conflict') {
        Start-Sleep -Milliseconds 780
        $base = Join-Path $run ".work/verify-ui-$FixturePort-$($process.Id)"
        & "$PSScriptRoot/verify/editor.ps1" @scenario -Base $base -VerifyEdit:$VerifyEdit -IsolatedEditor:$IsolatedEditor
    } else {
        & "$PSScriptRoot/verify/files.ps1" -Main $main -View $View -ImageBase $imageBase -ProcessId $process.Id
        if ($View -eq 'shared') { Save-ScenarioImage $other "$imageBase-2" }
    }
} finally {
    try { Stop-CaptureWindow $second } finally { Stop-CaptureWindow $process }
}

# Retain failures for diagnosis. Remove only this invocation's generated data.
$path = (Resolve-Path -LiteralPath $run).Path
if ([IO.Path]::GetDirectoryName($path) -ne $work -or
    [IO.Path]::GetFileName($path) -notmatch '^capture-[a-f0-9]{32}$') {
    throw "Unexpected capture path $path"
}
Remove-Item -LiteralPath $path -Recurse -Force
