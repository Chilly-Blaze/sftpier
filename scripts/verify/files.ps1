# Inspect the file window and any transient dialogs it opens.
param(
    [Parameter(Mandatory)][IntPtr]$Main,
    [Parameter(Mandatory)][uint32]$ProcessId,
    [Parameter(Mandatory)][string]$View,
    [Parameter(Mandatory)][string]$ImageBase
)
$ErrorActionPreference = 'Stop'
$handle = $Main
Start-Sleep -Milliseconds 780
if ($View.StartsWith('terminal-')) {
    & "$PSScriptRoot/terminal.ps1" -Main $main -View $View
}
if ($View -eq 'filter') {
    $list = [Capture]::GetDlgItem($main, 100)
    $initial = [Capture]::SendMessage($list, 0x1004, [UIntPtr]::Zero, [IntPtr]::Zero).ToInt32()
    [void][Capture]::SendMessage($main, 0x111, [UIntPtr]131, [IntPtr]::Zero)
    $filter = [Capture]::GetDlgItem($main, 132)
    foreach ($ch in 'TXT'.ToCharArray()) {
        [void][Capture]::PostMessage($filter, 0x102, [UIntPtr][int]$ch, [IntPtr]::Zero)
    }
    Start-Sleep -Milliseconds 600
    if (![Capture]::Tree($main).Contains("匹配 2 / $initial") -or
        [Capture]::SendMessage($list, 0x1004, [UIntPtr]::Zero, [IntPtr]::Zero).ToInt32() -ne 2) {
        throw 'Unexpected filter result'
    }
}
if ($View.StartsWith('monitor-')) {
    $expected = switch ($View) {
        'monitor-linux' { '25%' }
        'monitor-windows' { '42%' }
        'monitor-unavailable' { '监控数据不可用' }
    }
    for ($attempt=0; $attempt -lt 100 -and ![Capture]::Tree($main).Contains($expected); $attempt++) {
        Start-Sleep -Milliseconds 100
    }
    $snapshot = [Capture]::Tree($main)
    if (!$snapshot.Contains($expected) -or !$snapshot.Contains('已连接')) {
        throw "Missing expected monitor or SFTP status: $snapshot"
    }
}
if ($View -eq 'upload') {
    $handle = Get-WindowHandle $ProcessId 'SftPier.Form'
    $tree = [Capture]::Tree($handle)
    foreach ($expected in '重命名','覆盖远端','取消','README.txt') {
        if (!$tree.Contains($expected)) { throw $tree }
    }
}
if ($View -eq 'unknown') {
    $handle = Get-WindowHandle $ProcessId '#32770'
    if (![Capture]::Tree($handle).Contains('打开方式')) { throw [Capture]::Tree($handle) }
}
if ($View -eq 'remote-new') {
    [void][Capture]::PostMessage($main, 0x111, [UIntPtr]115, [IntPtr]::Zero)
    $handle = Get-WindowHandle $ProcessId 'SftPier.Form'
    Start-Sleep -Milliseconds 550
}

$settle = $View.StartsWith('monitor-') -or $View -eq 'transfers' -or $handle -ne $main
Save-ScenarioImage $handle $ImageBase -NoRedraw:($View -eq 'resized') -Settle:$settle

if ($View -in 'upload','unknown') {
    $cancel = if ($View -eq 'unknown') { 7 } else { 2 }
    [void][Capture]::PostMessage($handle, 0x111, [UIntPtr]$cancel, [IntPtr]::Zero)
    $handle = $main
    Start-Sleep -Milliseconds 450
    if ($View -eq 'upload' -and ![Capture]::Tree($main).Contains('已取消')) {
        throw [Capture]::Tree($main)
    }
}
if ($View -eq 'transfers') {
    $progress = [Capture]::GetDlgItem($main, 134)
    if (![Capture]::IsWindowVisible($progress)) { throw 'Missing transfer progress' }
    Start-Sleep -Milliseconds 1600
    if ([Capture]::IsWindowVisible($progress) -or ![Capture]::Tree($main).Contains('已连接')) {
        throw 'Transfer progress did not clear'
    }
}
if ($View -eq 'filter') {
    [void][Capture]::PostMessage($filter, 0x100, [UIntPtr]13, [IntPtr]::Zero)
    [void][Capture]::PostMessage($list, 0x100, [UIntPtr]113, [IntPtr]::Zero)
    $form = Get-WindowHandle $ProcessId 'SftPier.Form'
    $value = [Text.StringBuilder]::new(100)
    [void][Capture]::ReadText([Capture]::GetDlgItem($form, 100), 13, [UIntPtr]100, $value)
    [void][Capture]::PostMessage($form, 0x10, [UIntPtr]::Zero, [IntPtr]::Zero)
    if ($value.ToString() -ne 'README.txt') { throw "Wrong filtered target: $value" }
    Start-Sleep -Milliseconds 250
    [void][Capture]::PostMessage($list, 0x100, [UIntPtr]27, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 250
    if ([Capture]::IsWindowVisible($filter) -or
        [Capture]::SendMessage($list, 0x1004, [UIntPtr]::Zero, [IntPtr]::Zero).ToInt32() -ne $initial) {
        throw 'Esc did not restore the list'
    }
}
