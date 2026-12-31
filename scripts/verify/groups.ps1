# Use the isolated verification store. Post messages only to this test window,
# without moving the desktop mouse or typing into other applications.
param(
    [IntPtr]$Main, [uint32]$ProcessId, [string]$ImageBase, [string]$View,
    [string]$Base, [string]$FixturePort
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName Accessibility
Add-Type -Path "$PSScriptRoot/ListRows.cs" -ReferencedAssemblies ([Accessibility.IAccessible].Assembly.Location) `
    -CompilerOptions '/nowarn:1701'
$list = [Capture]::GetDlgItem($Main, 100)
$store = Join-Path $Base 'connections.json'
$names = '研发节点','归档主机','数据分析','预览环境'
$profiles = for ($i=0; $i -lt $names.Count; $i++) {
    @{name=$names[$i]; host="server-$i.example"; port=22; user="user$i"; key_file=''; secret=@()}
}
@{profiles=$profiles} | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $store -Encoding utf8
[void][Capture]::SendMessage($Main, 6, [UIntPtr]1, [IntPtr]::Zero)
Start-Sleep -Milliseconds 780

function Assert-RowCount([int]$Count) {
    for ($i=0; $i -lt 40; $i++) {
        $actual = [Capture]::SendMessage($list, 0x1004, [UIntPtr]::Zero, [IntPtr]::Zero).ToInt32()
        if ($actual -eq $Count) { return }
        Start-Sleep -Milliseconds 50
    }
    throw "Expected $Count rows, found $actual"
}

function Assert-Book([string]$Order, [string]$Members) {
    $snapshot = Get-Content -Raw -LiteralPath $store | ConvertFrom-Json
    $actual = $snapshot.profiles.name -join ','
    $grouped = @($snapshot.profiles | Where-Object group | ForEach-Object name) -join ','
    if ($actual -ne $Order -or $grouped -ne $Members) {
        throw "Unexpected connection order or group membership: $actual / $grouped"
    }
}

function Invoke-GroupForm([int]$Id, [string]$Name) {
    [void][Capture]::PostMessage($Main, 0x111, [UIntPtr]$Id, [IntPtr]::Zero)
    $form = Get-WindowHandle $ProcessId 'SftPier.Form'
    [void][Capture]::SetText([Capture]::GetDlgItem($form, 100), 12, [UIntPtr]::Zero, $Name)
    if ($Id -eq 107) { Save-ScenarioImage $form "$ImageBase-form" -Settle }
    [void][Capture]::PostMessage($form, 0x111, [UIntPtr]1, [IntPtr]::Zero)
    Wait-WindowText $Main '连接列表已保存'
    Start-Sleep -Milliseconds 200
}

Assert-RowCount 4
$bounds = [Capture+Rect]::new()
[void][Capture]::GetWindowRect($list, [ref]$bounds)
$x = $bounds.Left + 72
$blank = [IntPtr]((($bounds.Bottom + 10) -shl 16) -bor $x)
try {
    $menu = Open-ContextMenu $Main $ProcessId $blank "$ImageBase-menu" @('新建分组','新建连接')
} finally { Close-ContextMenu $Main }
Invoke-GroupForm $menu['新建分组'] '工作环境'
Assert-RowCount 5
try {
    $folder = Open-ContextMenu $list $ProcessId ([IntPtr](-1)) "$ImageBase-actions" @(
        '收起分组','在组内新建连接','重命名分组','解散分组'
    )
} finally { Close-ContextMenu $Main }
Invoke-GroupForm $folder['重命名分组'] '项目服务器'
$header = [Capture]::SendMessage($list, 0x101f, [UIntPtr]::Zero, [IntPtr]::Zero)
$head = [Capture+Rect]::new()
[void][Capture]::GetWindowRect($header, [ref]$head)
$line = [ListRows]::Find($list, '研发节点').Height
if ($line -le 0) { throw 'Missing list item height' }

function Open-ConnectionRow([string]$Name, [switch]$Group) {
    $row = [ListRows]::Find($list, $Name)
    $y = $row.Top + $row.Height / 2
    $point = [Capture]::ClientPoint($list, $x, $y)
    [void][Capture]::PostMessage($list, 0x201, [UIntPtr]1, $point)
    # Connection presses capture to the parent. Group rows keep native selection.
    $owner = if ($Group) { $list } else { $Main }
    [void][Capture]::PostMessage($owner, 0x202, [UIntPtr]::Zero, [Capture]::ClientPoint($owner, $x, $y))
    [void][Capture]::PostMessage($list, 0x203, [UIntPtr]1, $point)
    [void][Capture]::PostMessage($list, 0x202, [UIntPtr]::Zero, $point)
    Start-Sleep -Milliseconds 350
}

function Move-Connection([int]$From, [double]$To, [string]$Hint, [string]$Shot, [switch]$Cancel) {
    $start = [Capture]::ClientPoint($list, $x, ($head.Bottom + ($From + 0.5) * $line))
    $end = [Capture]::ClientPoint($Main, $x, ($head.Bottom + $To * $line))
    [void][Capture]::PostMessage($list, 0x201, [UIntPtr]1, $start)
    Wait-WindowText $Main 'Esc 取消' -TimeoutSeconds 4
    [void][Capture]::PostMessage($Main, 0x200, [UIntPtr]1, $end)
    Wait-WindowText $Main $Hint -TimeoutSeconds 4
    if ($Shot) { Save-ScenarioImage $Main "$ImageBase-$Shot" -Settle }
    if ($Cancel) {
        [void][Capture]::PostMessage($list, 0x100, [UIntPtr]27, [IntPtr]::Zero)
        Wait-WindowText $Main '长按拖动'
    } else {
        [void][Capture]::PostMessage($Main, 0x202, [UIntPtr]::Zero, $end)
        Wait-WindowText $Main '连接列表已保存'
    }
    Start-Sleep -Milliseconds 180
}

Move-Connection 4 1.2 '松开插入' 'reorder'
Assert-Book '预览环境,研发节点,归档主机,数据分析' ''
Move-Connection 2 0.5 '松开移入' 'move'
Assert-Book '预览环境,归档主机,数据分析,研发节点' '研发节点'
Move-Connection 4 1.8 '松开插入' ''
Assert-Book '预览环境,归档主机,研发节点,数据分析' '研发节点,数据分析'
Move-Connection 2 6.5 '松开移至未分组' '' -Cancel
Assert-Book '预览环境,归档主机,研发节点,数据分析' '研发节点,数据分析'
Move-Connection 2 6.5 '松开移至未分组' ''
Assert-Book '预览环境,归档主机,研发节点,数据分析' '研发节点'
Move-Connection 4 0.5 '松开移入' ''
[void][Capture]::PostMessage($list, 0x100, [UIntPtr]36, [IntPtr]::Zero)
[void][Capture]::PostMessage($list, 0x100, [UIntPtr]13, [IntPtr]::Zero)
Start-Sleep -Milliseconds 400
Assert-RowCount 3
Save-ScenarioImage $Main "$ImageBase-closed" -Settle
$search = [Capture]::GetDlgItem($Main, 102)
[void][Capture]::SetText($search, 12, [UIntPtr]::Zero, 'server-2')
Assert-RowCount 2
[void][Capture]::PostMessage($list, 0x100, [UIntPtr]35, [IntPtr]::Zero)
Assert-SelectedName $list $ProcessId '数据分析'
[void][Capture]::SetText($search, 12, [UIntPtr]::Zero, '')
Assert-RowCount 3
Open-ConnectionRow '项目服务器' -Group
Assert-RowCount 5
foreach ($click in 1..3) { Invoke-ColumnClick $list 0 }
Assert-Book '预览环境,归档主机,研发节点,数据分析' '研发节点,数据分析'
Save-ScenarioImage $Main $ImageBase -Settle

# A range selection can include a heading. Only move its connections.
[ListRows]::Find($list, '预览环境').Select($false)
[ListRows]::Find($list, '归档主机').Select($true)
[ListRows]::Find($list, '项目服务器').Select($true)
Move-Connection 3 0.5 '松开移入' ''
Assert-Book '研发节点,数据分析,预览环境,归档主机' '研发节点,数据分析,预览环境,归档主机'
if ([Capture]::SendMessage($list, 0x1032, [UIntPtr]::Zero, [IntPtr]::Zero).ToInt32() -ne 2) {
    throw 'Multi-selection was lost on drop'
}

if ($FixturePort) {
    # A double click on the new child must connect to that exact endpoint.
    [void][Capture]::PostMessage($list, 0x100, [UIntPtr]36, [IntPtr]::Zero)
    [void][Capture]::PostMessage($Main, 0x111, [UIntPtr]$folder['在组内新建连接'], [IntPtr]::Zero)
    $form = Get-WindowHandle $ProcessId 'SftPier.Form'
    $values = '组内回环','127.0.0.1',$FixturePort,'fixture','/','loopback-fixture'
    for ($i=0; $i -lt $values.Count; $i++) {
        [void][Capture]::SetText([Capture]::GetDlgItem($form, (100+$i)), 12, [UIntPtr]::Zero, $values[$i])
    }
    [void][Capture]::PostMessage($form, 0x111, [UIntPtr]1, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 450
    Assert-RowCount 6
    Assert-Book '研发节点,数据分析,预览环境,归档主机,组内回环' '研发节点,数据分析,预览环境,归档主机,组内回环'
    Open-ConnectionRow '组内回环'
    Wait-WindowText $Main '已连接 ·'
    [void][Capture]::PostMessage($Main, 0x111, [UIntPtr]113, [IntPtr]::Zero)
    Wait-WindowText $Main '长按拖动'
    Assert-RowCount 6
}

[ListRows]::Find($list, '项目服务器').Select($false)
[void][Capture]::PostMessage($Main, 0x111, [UIntPtr]$folder['解散分组'], [IntPtr]::Zero)
$confirm = Get-WindowHandle $ProcessId '#32770'
if (![Capture]::Tree($confirm).Contains('组内连接将全部保留')) { throw 'Incorrect dissolve confirmation' }
Save-ScenarioImage $confirm "$ImageBase-dissolve" -Settle
[void][Capture]::PostMessage($confirm, 0x111, [UIntPtr]6, [IntPtr]::Zero)
Wait-WindowText $Main '连接列表已保存'
$expected = '研发节点,数据分析,预览环境,归档主机'
if ($FixturePort) { $expected += ',组内回环' }
Assert-RowCount ($expected.Split(',').Length)
Assert-Book $expected ''

# A manual drop uses row identities even while a sort is active. The first
# two hosts in the sorted view are server-0 and server-1.
Invoke-ColumnClick $list 1
$first = if ($FixturePort) { 1 } else { 0 }
Move-Connection ($first+1) ($first+0.2) '松开插入' ''
Assert-Book ($expected.Replace('研发节点,数据分析,预览环境,归档主机','归档主机,研发节点,数据分析,预览环境')) ''
if ([ListRows]::Find($list, '归档主机').Top -ne $head.Bottom) {
    throw 'Manual sorting did not restore the saved order'
}

# Dragging near the bottom scrolls a full list. Dropping outside cancels.
$many = foreach ($i in 1..48) {
    @{name=('节点 {0:d2}' -f $i); host="server-$i.example"; user="user$i"; key_file=''; secret=@()}
}
@{profiles=$many} | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $store -Encoding utf8
[void][Capture]::SendMessage($Main, 6, [UIntPtr]1, [IntPtr]::Zero)
Assert-RowCount 48
$before = Get-Content -LiteralPath $store -Raw
[void][Capture]::GetWindowRect($list, [ref]$bounds)
$start = [Capture]::ClientPoint($list, $x, ($head.Bottom + 1.5 * $line))
$bottom = [Capture]::ClientPoint($Main, $x, ($bounds.Bottom - 4))
[void][Capture]::PostMessage($list, 0x201, [UIntPtr]1, $start)
Wait-WindowText $Main 'Esc 取消'
[void][Capture]::PostMessage($Main, 0x200, [UIntPtr]1, $bottom)
Wait-WindowText $Main '松开插入到“节点 48”之后' -TimeoutSeconds 20
Save-ScenarioImage $Main "$ImageBase-scroll" -Settle
if ([Capture]::SendMessage($list, 0x1027, [UIntPtr]::Zero, [IntPtr]::Zero).ToInt32() -le 0) {
    throw 'Expected auto-scroll while hovering at the bottom edge'
}
$outside = [Capture]::ClientPoint($Main, $x, ($bounds.Top - 10))
[void][Capture]::PostMessage($Main, 0x202, [UIntPtr]::Zero, $outside)
Wait-WindowText $Main '长按拖动'
if ((Get-Content -LiteralPath $store -Raw) -cne $before) { throw 'Cancelled drag changed the store' }

# Simulate a second writer between mouse-down and the drop. Even if a
# window activation is dispatched, stale indices must never be rebased.
[void][Capture]::PostMessage($list, 0x201, [UIntPtr]1, $start)
Wait-WindowText $Main 'Esc 取消'
$many[0].name = '另一窗口保存的连接'
@{profiles=$many} | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $store -Encoding utf8
$changed = Get-Content -LiteralPath $store -Raw
[void][Capture]::SendMessage($Main, 6, [UIntPtr]1, [IntPtr]::Zero)
$third = [Capture]::ClientPoint($Main, $x, ($head.Bottom + 2.8 * $line))
[void][Capture]::PostMessage($Main, 0x200, [UIntPtr]1, $third)
Wait-WindowText $Main '松开插入'
[void][Capture]::PostMessage($Main, 0x202, [UIntPtr]::Zero, $third)
$warning = Get-WindowHandle $ProcessId '#32770'
try {
    Save-ScenarioImage $warning "$ImageBase-stale" -Settle
    if (![Capture]::Tree($warning).Contains('连接列表已更新')) { throw 'Missing stale selection warning' }
} finally {
    [void][Capture]::PostMessage($warning, 0x10, [UIntPtr]::Zero, [IntPtr]::Zero)
}
for ($i=0; $i -lt 40 -and [Capture]::IsWindowVisible($warning); $i++) { Start-Sleep -Milliseconds 50 }
Wait-WindowText $Main '长按拖动'
if ((Get-Content -LiteralPath $store -Raw) -cne $changed) { throw 'Drag overwrote another window' }
[void][ListRows]::Find($list, '另一窗口保存的连接')
if ([Capture]::SendMessage($list, 0x1032, [UIntPtr]::Zero, [IntPtr]::Zero).ToInt32() -ne 0) {
    throw 'Stale selection was not cleared'
}
