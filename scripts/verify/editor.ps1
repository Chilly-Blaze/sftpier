# Own the editor lease and restore only this fixture's file after verification.
param(
    [Parameter(Mandatory)][IntPtr]$Main,
    [Parameter(Mandatory)][uint32]$ProcessId,
    [Parameter(Mandatory)][string]$View,
    [Parameter(Mandatory)][string]$ImageBase,
    [Parameter(Mandatory)][string]$Base,
    [Parameter(Mandatory)][string]$FixturePort,
    [switch]$VerifyEdit,
    [switch]$IsolatedEditor
)
$ErrorActionPreference = 'Stop'
$root = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$handle = $Main
$work = Join-Path $Base 'edits'
$lease = $null
$editor = [IntPtr]::Zero
$before = $null

try {
    $fixture = @(Get-ChildItem -Path "$root/.work/fixture-*/port" | Where-Object { (Get-Content $_.FullName) -eq $FixturePort })
    if ($fixture.Count -ne 1) { throw 'Expected one project-local fixture' }
    $remote = Get-Item -LiteralPath (Join-Path $fixture[0].DirectoryName 'remote/SftPier-verify-edit.txt')
    $originalTime = $remote.LastWriteTimeUtc
    for ($attempt=0; $attempt -lt 80; $attempt++) {
        if ([Capture]::Tree($main).Contains('正在监视保存')) { break }
        Start-Sleep -Milliseconds 100
    }
    if (![Capture]::Tree($main).Contains('正在监视保存')) { throw 'Edit session not started' }
    $file = @(Get-ChildItem -LiteralPath $work -File -Recurse -Filter 'SftPier-verify-edit *.txt')
    if ($file.Count -ne 1) { throw 'Isolated editor file was not found' }
    if ($IsolatedEditor) {
        # A shareable open handle models an editor that does not own a window.
        # The application's normal watcher detects both the save and release.
        $lease = [IO.File]::Open($file[0].FullName, 'Open', 'Read', 'ReadWrite')
        Start-Sleep -Milliseconds 800
    } else {
        $expected = $file[0].BaseName
        for ($attempt=0; $attempt -lt 50; $attempt++) {
            $editor = [Capture]::FindEditor($expected)
            if ($editor -ne [IntPtr]::Zero) { break }
            Start-Sleep -Milliseconds 100
        }
        if (!$editor -or $editor -eq [IntPtr]::Zero) {
            throw 'Notepad did not open this file. Use -IsolatedEditor to test without changing file associations.'
        }
    }
    if ($View -eq 'conflict') {
        $remote.LastWriteTimeUtc = $originalTime.AddMinutes(-1)
        [IO.File]::WriteAllText($file[0].FullName, 'conflict acceptance test')
        $handle = Get-WindowHandle $ProcessId 'SftPier.Form'
        Start-Sleep -Milliseconds 650
        if (![Capture]::Tree($handle).Contains('覆盖远端')) { throw 'Missing conflict prompt' }
    }

    Save-ScenarioImage $handle $ImageBase -Settle:($handle -ne $Main)
    if ($View -eq 'conflict') {
        $copy = Join-Path $remote.DirectoryName 'SftPier-verify-edit_copy.txt'
        if (Test-Path -LiteralPath $copy) { throw 'Test copy already exists' }
        [void][Capture]::PostMessage($handle, 0x111, [UIntPtr]1, [IntPtr]::Zero)
        for ($attempt=0; $attempt -lt 60 -and ![Capture]::Tree($main).Contains('已回传'); $attempt++) {
            Start-Sleep -Milliseconds 100
        }
        if ([IO.File]::ReadAllText($copy) -ne 'conflict acceptance test') { throw 'Save as failed' }
        Remove-Item -LiteralPath $copy
    }
    if ($View -eq 'edit' -and $VerifyEdit) {
        $before = [IO.File]::ReadAllBytes($remote.FullName)
        $payload = "acceptance test $([Guid]::NewGuid().ToString('N'))"
        [IO.File]::WriteAllText($file[0].FullName, $payload)
        for ($attempt=0; $attempt -lt 60 -and ![Capture]::Tree($main).Contains('已回传'); $attempt++) {
            Start-Sleep -Milliseconds 100
        }
        if (![Capture]::Tree($main).Contains('已回传')) { throw 'Edited content was not uploaded' }
        if ($lease) {
            $lease.Dispose()
            $lease = $null
        } else {
            [void][Capture]::PostMessage($editor, 0x10, [UIntPtr]::Zero, [IntPtr]::Zero)
        }
        for ($attempt=0; $attempt -lt 80; $attempt++) {
            if (!(Test-Path -LiteralPath $file[0].FullName) -and [Capture]::Tree($main).Contains('已清理')) { break }
            Start-Sleep -Milliseconds 100
        }
        if ((Test-Path -LiteralPath $file[0].FullName) -or ![Capture]::Tree($main).Contains('已清理')) {
            throw 'The local edit copy was not removed after closing the editor'
        }
        if ([IO.File]::ReadAllText($remote.FullName) -ne $payload) { throw 'Remote edit content differs' }
        'Edit verified, save uploaded, isolated file cleaned'
    }
} finally {
    if ($lease) { $lease.Dispose() }
    if ($null -ne $before -and [IO.File]::ReadAllText($remote.FullName) -eq $payload) {
        [IO.File]::WriteAllBytes($remote.FullName, $before)
    }
    if ($originalTime) { $remote.LastWriteTimeUtc = $originalTime }
    if ($editor -and $editor -ne [IntPtr]::Zero -and [Capture]::IsWindowVisible($editor)) {
        [void][Capture]::PostMessage($editor, 0x10, [UIntPtr]::Zero, [IntPtr]::Zero)
    }
    if ($main) {
        for ($attempt=0; $attempt -lt 45; $attempt++) {
            $status = [Capture]::Tree($main)
            if ($status.Contains('已清理') -or !$status.Contains('正在监视保存') -and !$status.Contains('已回传')) { break }
            Start-Sleep -Milliseconds 100
        }
    }
}
