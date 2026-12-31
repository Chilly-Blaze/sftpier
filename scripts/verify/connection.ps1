# Configure a new profile and optionally verify the saved credentials and jump route.
param(
    [Parameter(Mandatory)][IntPtr]$Main,
    [Parameter(Mandatory)][uint32]$ProcessId,
    [Parameter(Mandatory)][string]$View,
    [Parameter(Mandatory)][string]$ImageBase,
    [Parameter(Mandatory)][string]$Base,
    [string]$FixturePort
)
$ErrorActionPreference = 'Stop'

[void][Capture]::PostMessage($main, 0x111, [UIntPtr]103, [IntPtr]::Zero)
$handle = Get-WindowHandle $ProcessId 'SftPier.Form'
$advanced = [Capture]::GetDlgItem($handle, 18)
$jumps = [Capture]::GetDlgItem($handle, 10)
if ([Capture]::IsWindowVisible($jumps)) { throw 'Advanced settings should start collapsed' }
if ($View -in 'probe-jump','jump-edit','advanced') {
    [void][Capture]::SendMessage($advanced, 0xf5, [UIntPtr]::Zero, [IntPtr]::Zero)
    if (![Capture]::IsWindowVisible($jumps)) { throw 'Missing jump settings' }
}
if ($View -in 'probe-jump','jump-edit') {
    [void][Capture]::SendMessage([Capture]::GetDlgItem($handle, 10), 0xf5, [UIntPtr]::Zero, [IntPtr]::Zero)
    foreach ($hop in 1,2,3) {
        [void][Capture]::PostMessage($handle, 0x111, [UIntPtr]12, [IntPtr]::Zero)
        $dialog = Get-WindowHandle $ProcessId 'SftPier.Form' $handle
        $values = if ($hop -eq 1) { @('127.0.0.1',$FixturePort,'fixture') } else { @('jump.internal','2222','fixture') }
        for ($i=0; $i -lt 3; $i++) {
            [void][Capture]::SetText([Capture]::GetDlgItem($dialog, (100+$i)), 12, [UIntPtr]::Zero, $values[$i])
        }
        if ($hop -eq 2) {
            [void][Capture]::SendMessage([Capture]::GetDlgItem($dialog, 5), 0xf5, [UIntPtr]::Zero, [IntPtr]::Zero)
            if ($View -eq 'jump-edit') {
                $handle = $dialog
                break
            }
            if (!$env:SFTPIER_FIXTURE_KEY) { throw 'Missing fixture key' }
            [void][Capture]::SetText([Capture]::GetDlgItem($dialog, 106), 12, [UIntPtr]::Zero, $env:SFTPIER_FIXTURE_KEY)
        } else {
            [void][Capture]::SetText([Capture]::GetDlgItem($dialog, 105), 12, [UIntPtr]::Zero, 'loopback-fixture')
        }
        [void][Capture]::PostMessage($dialog, 0x111, [UIntPtr]1, [IntPtr]::Zero)
        for ($i=0; $i -lt 60 -and [Capture]::IsWindowVisible($dialog); $i++) { Start-Sleep -Milliseconds 50 }
        if ([Capture]::IsWindowVisible($dialog)) { throw 'Hop save failed' }
    }
    if ($View -eq 'probe-jump') {
        foreach ($cmd in 14,15,16) {
            [void][Capture]::SendMessage([Capture]::GetDlgItem($handle, $cmd), 0xf5, [UIntPtr]::Zero, [IntPtr]::Zero)
        }
        [void][Capture]::PostMessage($handle, 0x111, [UIntPtr]13, [IntPtr]::Zero)
        $dialog = Get-WindowHandle $ProcessId 'SftPier.Form' $handle
        if ([Capture]::SendMessage([Capture]::GetDlgItem($dialog, 5), 0xf0, [UIntPtr]::Zero, [IntPtr]::Zero).ToInt32() -ne 1) { throw 'Key selection lost' }
        [void][Capture]::PostMessage($dialog, 0x111, [UIntPtr]1, [IntPtr]::Zero)
        Start-Sleep -Milliseconds 250
    }
}
if ($View -eq 'probe-jump') {
    [void][Capture]::SendMessage($advanced, 0xf5, [UIntPtr]::Zero, [IntPtr]::Zero)
    if ([Capture]::IsWindowVisible($jumps) -or ![Capture]::Tree($handle).Contains('共 2 跳')) { throw 'Jump settings lost when collapsing' }
}
if ($View.StartsWith('probe-')) {
    if (!$FixturePort) { throw 'Missing fixture port' }
    $password = if ($View -ne 'probe-fail') { 'loopback-fixture' } else { 'invalid' }
    $values = if ($View -eq 'probe-jump') { @('本地测试','target.internal','2200','fixture','/',$password) }
              else { @('本地测试','127.0.0.1',$FixturePort,'fixture','/',$password) }
    for ($i=0; $i -lt $values.Count; $i++) {
        [void][Capture]::SetText([Capture]::GetDlgItem($handle, (100+$i)), 12, [UIntPtr]::Zero, $values[$i])
    }
    if ($View -eq 'probe-key') {
        if (!$env:SFTPIER_FIXTURE_KEY) { throw 'Missing fixture key' }
        [void][Capture]::SendMessage([Capture]::GetDlgItem($handle, 5), 0xf5, [UIntPtr]::Zero, [IntPtr]::Zero)
        [void][Capture]::SetText([Capture]::GetDlgItem($handle, 106), 12, [UIntPtr]::Zero, $env:SFTPIER_FIXTURE_KEY)
    }
    [void][Capture]::SendMessage([Capture]::GetDlgItem($handle, 7), 0xf5, [UIntPtr]::Zero, [IntPtr]::Zero)
    $expected = if ($View -ne 'probe-fail') { '测试成功' } else { '测试失败' }
    for ($i=0; $i -lt 150 -and ![Capture]::Tree($handle).Contains($expected); $i++) {
        Start-Sleep -Milliseconds 100
    }
    if (![Capture]::Tree($handle).Contains($expected)) { throw [Capture]::Tree($handle) }
}
if ($View -eq 'new-key') {
    [void][Capture]::SendMessage([Capture]::GetDlgItem($handle, 5), 0xf5, [UIntPtr]::Zero, [IntPtr]::Zero)
}
if ($View -eq 'password') {
    $edit = [Capture]::GetDlgItem($handle,105)
    $reveal = [Capture]::GetDlgItem($handle,19)
    [void][Capture]::SetText($edit,12,[UIntPtr]::Zero,'test-1234')
    foreach ($masked in $false,$true,$false) {
        [void][Capture]::SendMessage($reveal,0xf5,[UIntPtr]::Zero,[IntPtr]::Zero)
        if (([Capture]::SendMessage($edit,0xd2,[UIntPtr]::Zero,[IntPtr]::Zero).ToInt32() -ne 0) -ne $masked) {
            throw 'Password visibility did not toggle'
        }
    }
}
$keyMode = $View -in 'new-key','jump-edit','probe-key'
if ([Capture]::IsWindowVisible([Capture]::GetDlgItem($handle,19)) -eq $keyMode -or
    [Capture]::IsWindowVisible([Capture]::GetDlgItem($handle,105)) -eq $keyMode -or
    [Capture]::IsWindowVisible([Capture]::GetDlgItem($handle,106)) -ne $keyMode) { throw ('Expected only one login field ' + [Capture]::Tree($handle)) }
if ($View -eq 'new-windows') {
    $system = [Capture]::GetDlgItem($handle, 3)
    [void][Capture]::SendMessage($system, 0x14e, [UIntPtr]1, [IntPtr]::Zero)
    [void][Capture]::SendMessage($handle, 0x111, [UIntPtr]0x10003, $system)
}

Start-Sleep -Milliseconds 780
Save-ScenarioImage $handle $ImageBase -Settle
if (!$View.StartsWith('probe-')) { return }

if (Test-Path "$base/known-hosts.json") { throw 'Probe wrote a pin' }
[void][Capture]::PostMessage($handle, 0x111, [UIntPtr]1, [IntPtr]::Zero)
for ($i=0; $i -lt 40 -and !(Test-Path "$base/connections.json"); $i++) {
    Start-Sleep -Milliseconds 100
}
$saved = Get-Content "$base/connections.json" -Raw | ConvertFrom-Json
if ($saved.profiles[0].name -ne '本地测试') { throw 'Save after test failed' }
if ($View -eq 'probe-key' -and ($saved.profiles[0].key_file -ne $env:SFTPIER_FIXTURE_KEY -or
    $saved.profiles[0].secret.Count -ne 0)) { throw 'Key profile saved incorrectly' }
if ($View -eq 'probe-ok') {
    $list = [Capture]::GetDlgItem($main, 100)
    [void][Capture]::PostMessage($list, 0x100, [UIntPtr]36, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 200
    [void][Capture]::PostMessage($main, 0x111, [UIntPtr]104, [IntPtr]::Zero)
    $handle = Get-WindowHandle $ProcessId 'SftPier.Form'
    [void][Capture]::SendMessage([Capture]::GetDlgItem($handle, 19), 0xf5, [UIntPtr]::Zero, [IntPtr]::Zero)
    $edit = [Capture]::GetDlgItem($handle,105)
    $value = [Text.StringBuilder]::new(64)
    [void][Capture]::ReadText($edit, 13, [UIntPtr]64, $value)
    if ($value.ToString() -ne 'loopback-fixture') { throw 'Saved fixture password was not displayed' }
    foreach ($id in 5,17) {
        [void][Capture]::SendMessage([Capture]::GetDlgItem($handle,$id),0xf5,[UIntPtr]::Zero,[IntPtr]::Zero)
    }
    if (![Capture]::SendMessage($edit,0xd2,[UIntPtr]::Zero,[IntPtr]::Zero).ToInt32()) { throw 'Password left unmasked' }
}
if ($View -eq 'probe-jump') {
    $route = $saved.profiles[0].jumps
    if ($route.Count -ne 2 -or $route[0].host -ne '127.0.0.1' -or $route[1].host -ne 'jump.internal') {
        throw 'Jump order not saved'
    }
    $list = [Capture]::GetDlgItem($main, 100)
    [void][Capture]::PostMessage($list, 0x100, [UIntPtr]36, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 250
    [void][Capture]::PostMessage($main, 0x111, [UIntPtr]106, [IntPtr]::Zero)
    for ($i=0; $i -lt 100 -and ![Capture]::Tree($main).Contains('已连接'); $i++) { Start-Sleep -Milliseconds 100 }
    if (![Capture]::Tree($main).Contains('已连接')) { throw [Capture]::Tree($main) }
    [void][Capture]::SendMessage([Capture]::GetDlgItem($main, 135), 0xf5, [UIntPtr]::Zero, [IntPtr]::Zero)
    for ($i=0; $i -lt 100 -and ![Capture]::Tree($main).Contains('终端 · 已连接'); $i++) { Start-Sleep -Milliseconds 100 }
    if (![Capture]::Tree($main).Contains('终端 · 已连接')) { throw [Capture]::Tree($main) }
    Write-Verbose ([Capture]::Tree($main))
}
'Saved verified'
