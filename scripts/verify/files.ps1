# Inspect the file window and any transient dialogs it opens.
param(
    [Parameter(Mandatory)][IntPtr]$Main,
    [Parameter(Mandatory)][uint32]$ProcessId,
    [Parameter(Mandatory)][string]$View,
    [Parameter(Mandatory)][string]$ImageBase
)
$ErrorActionPreference = 'Stop'
$handle = $Main
if ($View -eq 'transfers') {
    Wait-WindowText $main '传输完成'
    Start-Sleep -Milliseconds 300
} else {
    Start-Sleep -Milliseconds 780
}
if ($View -in 'remote','shared','remote-new','filter','sort' -or $View.StartsWith('terminal-')) {
    Wait-WindowText $main '已连接 ·'
}
if ($View -eq 'sort') {
    $list = [Capture]::GetDlgItem($main, 100)
    [void][Capture]::PostMessage($list, 0x100, [UIntPtr]36, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 150
    # Keep the same directory selected through all three states.
    foreach ($expectedRow in 5,5,0) {
        Invoke-ColumnClick $list 1
        $row = [Capture]::SendMessage($list, 0x100c, [UIntPtr]::MaxValue, [IntPtr]2).ToInt32()
        if ($row -ne $expectedRow) { throw "Lost selection at row $row, expected $expectedRow" }
    }
    foreach ($expected in 'settings.json','archive.bin','备份') {
        Invoke-ColumnClick $list 1
        [void][Capture]::PostMessage($list, 0x100, [UIntPtr]36, [IntPtr]::Zero)
        Assert-SelectedName $list $ProcessId $expected
    }
    Invoke-ColumnClick $list 0
    [void][Capture]::PostMessage($list, 0x100, [UIntPtr]36, [IntPtr]::Zero)
    Assert-SelectedName $list $ProcessId 'archive.bin'
    Invoke-ColumnClick $list 2
    Invoke-ColumnClick $list 1
    Invoke-ColumnClick $list 1
}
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
    Wait-WindowText $main "匹配 2 / $initial"
    if ([Capture]::SendMessage($list, 0x1004, [UIntPtr]::Zero, [IntPtr]::Zero).ToInt32() -ne 2) {
        throw 'Unexpected filter result'
    }
}
if ($View.StartsWith('monitor-')) {
    $expected = switch ($View) {
        'monitor-linux' { '25%' }
        'monitor-windows' { '42%' }
        'monitor-unavailable' { '监控数据不可用' }
    }
    Wait-WindowText $main @($expected, '已连接 ·')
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

$settle = $View.StartsWith('monitor-') -or $View -in 'transfers','filter' -or $handle -ne $main
Save-ScenarioImage $handle $ImageBase -NoRedraw:($View -eq 'resized') -Settle:$settle

if ($View -in 'upload','unknown') {
    $cancel = if ($View -eq 'unknown') { 7 } else { 2 }
    [void][Capture]::PostMessage($handle, 0x111, [UIntPtr]$cancel, [IntPtr]::Zero)
    $handle = $main
    if ($View -eq 'upload') { Wait-WindowText $main '已取消' }
    else { Wait-WindowText $main '已连接 ·' }
}
if ($View -eq 'transfers') {
    $progress = [Capture]::GetDlgItem($main, 134)
    if (![Capture]::IsWindowVisible($progress)) { throw 'Missing transfer progress' }
    Wait-WindowText $main '已连接 ·'
    if ([Capture]::IsWindowVisible($progress)) {
        throw 'Transfer progress did not clear'
    }
}
if ($View -eq 'filter') {
    [void][Capture]::PostMessage($filter, 0x100, [UIntPtr]13, [IntPtr]::Zero)
    Assert-SelectedName $list $ProcessId 'README.txt'
    [void][Capture]::PostMessage($list, 0x100, [UIntPtr]27, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 250
    if ([Capture]::IsWindowVisible($filter) -or
        [Capture]::SendMessage($list, 0x1004, [UIntPtr]::Zero, [IntPtr]::Zero).ToInt32() -ne $initial) {
        throw 'Esc did not restore the list'
    }
}
