# Called by capture.ps1 with a connected loopback fixture.
param([Parameter(Mandatory)][IntPtr]$Main, [Parameter(Mandatory)][string]$View)
$ErrorActionPreference = 'Stop'

function Send-TerminalText([string]$Text) {
    foreach ($ch in $Text.ToCharArray()) {
        [void][Capture]::PostMessage($terminal, 0x102, [UIntPtr][int]$ch, [IntPtr]::Zero)
    }
}

function Invoke-TerminalButton([int]$Id) {
    $button = [Capture]::GetDlgItem($terminal, $Id)
    if (![Capture]::IsWindowVisible($button)) { throw "Missing terminal button $Id" }
    [void][Capture]::SendMessage($button, 0xf5, [UIntPtr]::Zero, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 180
}

$open = [Capture]::GetDlgItem($main, 135)
for ($attempt=0; $attempt -lt 80 -and ![Capture]::IsWindowVisible($open); $attempt++) {
    Start-Sleep -Milliseconds 100
}
if (![Capture]::IsWindowVisible($open)) { throw 'Missing terminal button' }
[void][Capture]::SendMessage($open, 0xf5, [UIntPtr]::Zero, [IntPtr]::Zero)
$terminal = [Capture]::GetDlgItem($main, 136)
if (!$terminal -or ![Capture]::IsWindowVisible($terminal)) { throw 'Missing terminal' }
if ($View -eq 'terminal-bottom') {
    Invoke-TerminalButton 138
}
for ($attempt=0; $attempt -lt 100; $attempt++) {
    $tree = [Capture]::Tree($main)
    if ($tree.Contains('终端 · 已连接')) { break }
    if ($tree.Contains('终端 · 连接失败')) { throw 'Terminal request failed. Start the fixture with --terminal.' }
    Start-Sleep -Milliseconds 100
}
if (!$tree.Contains('终端 · 已连接')) { throw 'Timed out waiting for SSH shell' }

Send-TerminalText "pwd`rls`rcolors`rstty size`r"
Start-Sleep -Milliseconds 650

switch ($View) {
    'terminal-search' {
        Invoke-TerminalButton 143
        $query = [Capture]::GetDlgItem($terminal, 144)
        if (![Capture]::IsWindowVisible($query) -or
            [Capture]::IsWindowVisible([Capture]::GetDlgItem($terminal, 140))) {
            throw 'Search bar and normal tools must be mutually exclusive'
        }
        [void][Capture]::SetText($query, 12, [UIntPtr]::Zero, 'fixture')
        Start-Sleep -Milliseconds 250
        Invoke-TerminalButton 145
        Invoke-TerminalButton 146
        Invoke-TerminalButton 147
        if ([Capture]::IsWindowVisible($query)) { throw 'Search field remained visible' }
        Invoke-TerminalButton 143
        [void][Capture]::SetText($query, 12, [UIntPtr]::Zero, '项目')
    }
    'terminal-zoom' {
        # WM_MOUSEWHEEL, three positive notches, MK_CONTROL.
        [void][Capture]::SendMessage($terminal, 0x20a, [UIntPtr]((360 -shl 16) -bor 8), [IntPtr]::Zero)
        Start-Sleep -Milliseconds 250
        Send-TerminalText "stty size`r"
    }
    'terminal-scroll' {
        Send-TerminalText ("pwd`r" * 32)
        Start-Sleep -Milliseconds 1200
        [void][Capture]::SendMessage($terminal, 0x20a, [UIntPtr](2400 -shl 16), [IntPtr]::Zero)
    }
    'terminal-restore' {
        Send-TerminalText "mark resumed`r"
        Invoke-TerminalButton 139
        if ([Capture]::IsWindowVisible($terminal)) { throw 'Terminal failed to hide' }
        [void][Capture]::SendMessage($open, 0xf5, [UIntPtr]::Zero, [IntPtr]::Zero)
        if ([Capture]::GetDlgItem($main, 136) -ne $terminal -or ![Capture]::IsWindowVisible($terminal)) {
            throw 'Terminal child was replaced or stayed hidden'
        }
        Send-TerminalText "mark`r"
    }
}
Start-Sleep -Milliseconds 580
