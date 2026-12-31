param(
    [Parameter(Mandatory)][string]$Stage,
    [string]$Binary = 'target/debug/sftpier.exe',
    [ValidateSet('connections','resized','new','new-windows','new-key','password','advanced','probe-ok','probe-key','probe-fail','probe-jump','jump-edit','remote','shared','upload','unknown','remote-new','filter','transfers','edit','conflict','monitor-linux','monitor-windows','monitor-unavailable','terminal-right','terminal-bottom')][string]$View = 'connections',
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
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class Capture {
    public delegate bool EnumProc(IntPtr hwnd, IntPtr state);
    [StructLayout(LayoutKind.Sequential)]
    public struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr state);
    [DllImport("user32.dll")] public static extern bool EnumChildWindows(IntPtr hwnd, EnumProc cb, IntPtr state);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint p);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out Rect r);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int n);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr value);
    [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int attr, out Rect r, int size);
    [DllImport("dwmapi.dll")] public static extern int DwmFlush();
    [DllImport("user32.dll")] public static extern bool RedrawWindow(IntPtr h, IntPtr rect, IntPtr region, uint flags);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint flags);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr insert, int x, int y, int w, int height, uint flags);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int count);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder s, int count);
    [DllImport("user32.dll")] public static extern int GetDlgCtrlID(IntPtr h);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, UIntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr h, int id);
    [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr h, uint m, UIntPtr w, IntPtr l);
    [DllImport("user32.dll", EntryPoint="SendMessageW", CharSet=CharSet.Unicode)]
    public static extern IntPtr ReadText(IntPtr h, uint m, UIntPtr w, StringBuilder text);
    [DllImport("user32.dll", EntryPoint="SendMessageW", CharSet=CharSet.Unicode)]
    public static extern IntPtr SetText(IntPtr h, uint m, UIntPtr w, string text);
    public static IntPtr Find(uint pid, string cls) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, state) => {
            uint p; GetWindowThreadProcessId(h, out p);
            var name = new StringBuilder(100); GetClassName(h, name, 100);
            if (p != pid || name.ToString() != cls) return true;
            found = h; return false;
        }, IntPtr.Zero);
        return found;
    }
    public static IntPtr FindEditor(string prefix) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, state) => {
            if (!IsWindowVisible(h)) return true;
            var text = new StringBuilder(300); GetWindowText(h, text, 300);
            if (!text.ToString().StartsWith(prefix, StringComparison.Ordinal)) return true;
            var cls = new StringBuilder(100);
            GetClassName(h, cls, cls.Capacity);
            if (cls.ToString() != "Notepad") return true;
            found = h; return false;
        }, IntPtr.Zero);
        return found;
    }
    public static string Tree(IntPtr h) {
        var snapshot = new StringBuilder();
        EnumChildWindows(h, (c, state) => {
            if (!IsWindowVisible(c)) return true;
            var name = new StringBuilder(100);
            var text = new StringBuilder(500);
            GetClassName(c, name, 100);
            if (name.ToString() != "Edit") GetWindowText(c, text, 500);
            Rect r; GetWindowRect(c, out r);
            snapshot.AppendLine($"{GetDlgCtrlID(c)} {name} [{r.Left},{r.Top} - {r.Right},{r.Bottom}] {text}");
            return true;
        }, IntPtr.Zero);
        return snapshot.ToString();
    }
}
'@
function Get-WindowHandle([uint32]$ProcessId,[string]$Class,[IntPtr]$Except = [IntPtr]::Zero) {
    for ($attempt=0; $attempt -lt 60; $attempt++) {
        $handle = [Capture]::Find($ProcessId, $Class)
        if ($handle -ne [IntPtr]::Zero -and $handle -ne $Except -and
            ($Class -eq 'SftPier.Main' -or [Capture]::IsWindowVisible($handle))) { return $handle }
        Start-Sleep -Milliseconds 100
    }
    throw "Window $Class did not appear"
}

function Save-WindowImage([IntPtr]$handle, [string]$FileName) {
    $name = Join-Path $destination $FileName
    [void][Capture]::DwmFlush()
    $frame = [Capture+Rect]::new()
    $bounds = [Capture+Rect]::new()
    if (![Capture]::GetWindowRect($handle, [ref]$bounds)) { throw 'GetWindowRect failed' }
    if ([Capture]::DwmGetWindowAttribute($handle, 9, [ref]$frame, 16) -ne 0) { $frame = $bounds }
    $full = [Drawing.Bitmap]::new(($bounds.Right - $bounds.Left), ($bounds.Bottom - $bounds.Top))
    $graphics = [Drawing.Graphics]::FromImage($full)
    try {
        $dc = $graphics.GetHdc()
        try {
            if (![Capture]::PrintWindow($handle, $dc, 2)) { throw 'PrintWindow failed' }
        } finally { $graphics.ReleaseHdc($dc) }
        $crop = [Drawing.Rectangle]::FromLTRB(($frame.Left-$bounds.Left), ($frame.Top-$bounds.Top),
            ($frame.Right-$bounds.Left), ($frame.Bottom-$bounds.Top))
        $image = $full.Clone($crop, [Drawing.Imaging.PixelFormat]::Format32bppRgb)
        try {
            $image.Save("$name.png", [Drawing.Imaging.ImageFormat]::Png)
            [IO.File]::WriteAllText("$name-controls.txt", [Capture]::Tree($handle))
            Get-Item -LiteralPath "$name.png"
        } finally { $image.Dispose() }
    } finally { $graphics.Dispose(); $full.Dispose() }
}

[void][Capture]::SetThreadDpiAwarenessContext([IntPtr](-4))
$appArguments = @('--verify-ui')
if ($View -in 'remote','shared','upload','unknown','remote-new','filter','transfers','edit','conflict' -or $View.StartsWith('monitor-') -or $View.StartsWith('terminal-')) {
    if (!$FixturePort) { throw 'FixturePort is required for a remote capture.' }
    $appArguments = @('--verify-server', $FixturePort, $View)
    if ($View -in 'edit','conflict') {
        $appArguments[2] = if ($IsolatedEditor) { 'edit-isolated' } else { 'edit' }
    }
    if ($View -eq 'shared') { $appArguments[2] = 'remote' }
}
$process = Start-Process -FilePath $binary -WorkingDirectory $root -ArgumentList $appArguments -PassThru -WindowStyle Hidden
try {
    $main = Get-WindowHandle $process.Id 'SftPier.Main'
    # Apply the startup bounds synchronously before sizing the file pane.
    [void][Capture]::ShowWindow($main, 5)
    [void][Capture]::SetWindowPos($main, [IntPtr]::Zero, 64, 64, $Width, $Height, 0x40)
    [void][Capture]::SetForegroundWindow($main)
    $handle = $main
    if ($View -eq 'shared') {
        $second = Start-Process -FilePath $binary -WorkingDirectory $root -ArgumentList $appArguments -PassThru -WindowStyle Hidden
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
    if ($View -in 'new','new-windows','new-key','password','advanced','probe-ok','probe-key','probe-fail','probe-jump','jump-edit') {
        [void][Capture]::PostMessage($main, 0x111, [UIntPtr]103, [IntPtr]::Zero)
        $handle = Get-WindowHandle $process.Id 'SftPier.Form'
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
                $dialog = Get-WindowHandle $process.Id 'SftPier.Form' $handle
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
                $dialog = Get-WindowHandle $process.Id 'SftPier.Form' $handle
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
    }
    Start-Sleep -Milliseconds 780
    if ($View.StartsWith('terminal-')) {
        $open = [Capture]::GetDlgItem($main, 135)
        for ($attempt=0; $attempt -lt 80 -and ![Capture]::IsWindowVisible($open); $attempt++) {
            Start-Sleep -Milliseconds 100
        }
        if (![Capture]::IsWindowVisible($open)) { throw 'Missing terminal button' }
        [void][Capture]::SendMessage($open, 0xf5, [UIntPtr]::Zero, [IntPtr]::Zero)
        $terminal = [Capture]::GetDlgItem($main, 136)
        if (!$terminal -or ![Capture]::IsWindowVisible($terminal)) { throw 'Missing terminal' }
        if ($View -eq 'terminal-bottom') {
            [void][Capture]::SendMessage([Capture]::GetDlgItem($terminal, 138), 0xf5, [UIntPtr]::Zero, [IntPtr]::Zero)
        }
        for ($attempt=0; $attempt -lt 100; $attempt++) {
            $tree = [Capture]::Tree($main)
            if ($tree.Contains('终端 · 已连接')) { break }
            if ($tree.Contains('终端 · 连接失败')) { throw 'Terminal request failed. Start the fixture with --terminal.' }
            Start-Sleep -Milliseconds 100
        }
        if (!$tree.Contains('终端 · 已连接')) { throw 'Timed out waiting for SSH shell' }
        foreach ($ch in "pwd`rls`rcolors`rstty size`r".ToCharArray()) {
            [void][Capture]::PostMessage($terminal, 0x102, [UIntPtr][int]$ch, [IntPtr]::Zero)
        }
        Start-Sleep -Milliseconds 550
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
    if ($View -in 'edit','conflict') {
        $fixture = @(Get-ChildItem -Path "$root/.work/fixture-*/port" | Where-Object { (Get-Content $_.FullName) -eq $FixturePort })
        if ($fixture.Count -ne 1) { throw 'Expected one project-local fixture' }
        $remote = Get-Item -LiteralPath (Join-Path $fixture[0].DirectoryName 'remote/SftPier-verify-edit.txt')
        $originalTime = $remote.LastWriteTimeUtc
        $work = Join-Path $root ".work/verify-ui-$FixturePort-$($process.Id)/edits"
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
    }
    if ($View -eq 'conflict') {
        $remote.LastWriteTimeUtc = $originalTime.AddMinutes(-1)
        [IO.File]::WriteAllText($file[0].FullName, 'conflict acceptance test')
        $handle = Get-WindowHandle $process.Id 'SftPier.Form'
        Start-Sleep -Milliseconds 650
        if (![Capture]::Tree($handle).Contains('覆盖远端')) { throw 'Missing conflict prompt' }
    }
    if ($View -eq 'upload') {
        $handle = Get-WindowHandle $process.Id 'SftPier.Form'
        $tree = [Capture]::Tree($handle)
        foreach ($expected in '重命名','覆盖远端','取消','README.txt') {
            if (!$tree.Contains($expected)) { throw $tree }
        }
    }
    if ($View -eq 'unknown') {
        $handle = Get-WindowHandle $process.Id '#32770'
        if (![Capture]::Tree($handle).Contains('打开方式')) { throw [Capture]::Tree($handle) }
    }
    if ($View -eq 'remote-new') {
        [void][Capture]::PostMessage($main, 0x111, [UIntPtr]115, [IntPtr]::Zero)
        $handle = Get-WindowHandle $process.Id 'SftPier.Form'
        Start-Sleep -Milliseconds 550
    }
    if ($View -ne 'resized') {
        [void][Capture]::RedrawWindow($handle, [IntPtr]::Zero, [IntPtr]::Zero, 0x581)
    }
    if ($View.StartsWith('monitor-') -or $View -eq 'transfers' -or $handle -ne $main) {
        Start-Sleep -Milliseconds 350
    }
    Save-WindowImage $handle "$Stage-$View"
    if ($View -in 'upload','unknown') {
        $cancel = if ($View -eq 'unknown') { 7 } else { 2 }
        [void][Capture]::PostMessage($handle, 0x111, [UIntPtr]$cancel, [IntPtr]::Zero)
        $handle = $main
        Start-Sleep -Milliseconds 450
        if ($View -eq 'upload' -and ![Capture]::Tree($main).Contains('已取消')) {
            throw [Capture]::Tree($main)
        }
    }
    if ($View -eq 'shared') {
        Save-WindowImage $other "$Stage-$View-2"
    }
    if ($View.StartsWith('probe-')) {
        $base = Join-Path $root ".work/verify-ui-0-$($process.Id)"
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
            $handle = Get-WindowHandle $process.Id 'SftPier.Form'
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
            [Capture]::Tree($main)
        }
        'Saved verified'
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
        $form = Get-WindowHandle $process.Id 'SftPier.Form'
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
    if ($second -and !$second.HasExited) {
        if ($other) { [void][Capture]::PostMessage($other, 0x10, [UIntPtr]::Zero, [IntPtr]::Zero) }
        if (!$second.WaitForExit(3000)) { $second.Kill() }
    }
    if ($null -ne $before -and [IO.File]::ReadAllText($remote.FullName) -eq $payload) {
        [IO.File]::WriteAllBytes($remote.FullName, $before)
    }
    if ($originalTime) { $remote.LastWriteTimeUtc = $originalTime }
    if ($editor -and $editor -ne [IntPtr]::Zero -and [Capture]::IsWindowVisible($editor)) {
        [void][Capture]::PostMessage($editor, 0x10, [UIntPtr]::Zero, [IntPtr]::Zero)
    }
    if ($View -eq 'edit' -and !$process.HasExited -and $main) {
        for ($attempt=0; $attempt -lt 45; $attempt++) {
            $status = [Capture]::Tree($main)
            if ($status.Contains('已清理') -or !$status.Contains('正在监视保存')) { break }
            Start-Sleep -Milliseconds 100
        }
    }
    if (!$process.HasExited) {
        if ($handle -and $handle -ne $main) { [void][Capture]::PostMessage($handle, 0x10, [UIntPtr]::Zero, [IntPtr]::Zero) }
        if ($main) { [void][Capture]::PostMessage($main, 0x10, [UIntPtr]::Zero, [IntPtr]::Zero) }
        if (!$process.WaitForExit(3000)) { $process.Kill() }
    }
}
