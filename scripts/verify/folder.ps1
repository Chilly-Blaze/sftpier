# Drive creation in a directory with no empty rows. The fixed margins are
# painted by the parent and have to work with an existing selection.
param([IntPtr]$Main, [uint32]$ProcessId, [string]$ImageBase, [string]$View)
$ErrorActionPreference = 'Stop'
$list = [Capture]::GetDlgItem($Main, 100)
$bounds = [Capture+Rect]::new()
[void][Capture]::GetWindowRect($list, [ref]$bounds)
[void][Capture]::PostMessage($list, 0x100, [UIntPtr]35, [IntPtr]::Zero)
Start-Sleep -Milliseconds 350
if ([Capture]::SendMessage($list, 0x1027, [UIntPtr]::Zero, [IntPtr]::Zero).ToInt32() -le 0) {
    throw 'Expected a scrolled list. Start the fixture with --long-list.'
}
Save-ScenarioImage $Main "$ImageBase-scrolled"

function New-RemoteItem([int]$X, [int]$Y, [string]$Command, [string]$Name) {
    $point = [IntPtr](($Y -shl 16) -bor ($X -band 0xffff))
    try {
        $items = Open-ContextMenu $Main $ProcessId $point "$ImageBase-menu" @('新建文件夹','新建文件','上传文件')
        if ($items.Contains('删除')) { throw 'The blank margin hit a file' }
    } finally { Close-ContextMenu $Main }
    [void][Capture]::PostMessage($Main, 0x111, [UIntPtr]$items[$Command], [IntPtr]::Zero)
    $form = Get-WindowHandle $ProcessId 'SftPier.Form'
    [void][Capture]::SetText([Capture]::GetDlgItem($form, 100), 12, [UIntPtr]::Zero, $Name)
    if ($Command -eq '新建文件夹') { Save-ScenarioImage $form "$ImageBase-form" -Settle }
    [void][Capture]::PostMessage($form, 0x111, [UIntPtr]1, [IntPtr]::Zero)
    Wait-WindowText $Main "已$Command · $Name" -Failure '远程操作失败'
    Assert-SelectedName $list $ProcessId $Name
}

New-RemoteItem ($bounds.Left + 120) ($bounds.Bottom + 10) '新建文件夹' '文档归档'
New-RemoteItem ($bounds.Right + 6) ($bounds.Top + 75) '新建文件' '任务清单.md'
Save-ScenarioImage $Main $ImageBase -Settle
