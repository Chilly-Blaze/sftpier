# Shared Win32 inspection, capture and teardown for all acceptance scenarios.
Add-Type -AssemblyName System.Drawing
Add-Type -Path "$PSScriptRoot/Capture.cs"
[void][Capture]::SetThreadDpiAwarenessContext([IntPtr](-4))

function Get-WindowHandle([uint32]$ProcessId,[string]$Class,[IntPtr]$Except = [IntPtr]::Zero) {
    for ($attempt=0; $attempt -lt 60; $attempt++) {
        $handle = [Capture]::Find($ProcessId, $Class)
        if ($handle -ne [IntPtr]::Zero -and $handle -ne $Except -and
            ($Class -eq 'SftPier.Main' -or [Capture]::IsWindowVisible($handle))) { return $handle }
        Start-Sleep -Milliseconds 100
    }
    throw "Window $Class did not appear"
}

function Invoke-ColumnClick([IntPtr]$List, [int]$Column) {
    $header = [Capture]::SendMessage($List, 0x101f, [UIntPtr]::Zero, [IntPtr]::Zero)
    if ([Capture]::SendMessage($header, 0x1200, [UIntPtr]::Zero, [IntPtr]::Zero).ToInt32() -ne 3) {
        throw 'Expected three visible columns'
    }
    $x = 24
    for ($i = 0; $i -lt $Column; $i++) {
        $x += [Capture]::SendMessage($List, 0x101d, [UIntPtr]$i, [IntPtr]::Zero).ToInt32()
    }
    $point = [IntPtr]((12 -shl 16) -bor $x)
    [void][Capture]::PostMessage($header, 0x201, [UIntPtr]1, $point)
    [void][Capture]::PostMessage($header, 0x202, [UIntPtr]::Zero, $point)
    Start-Sleep -Milliseconds 160
}

function Assert-SelectedName([IntPtr]$List, [uint32]$ProcessId, [string]$Expected) {
    # F2 asks the actual command handler which item its row resolves to.
    [void][Capture]::PostMessage($List, 0x100, [UIntPtr]113, [IntPtr]::Zero)
    $form = Get-WindowHandle $ProcessId 'SftPier.Form'
    $value = [Text.StringBuilder]::new(100)
    [void][Capture]::ReadText([Capture]::GetDlgItem($form, 100), 13, [UIntPtr]100, $value)
    [void][Capture]::PostMessage($form, 0x10, [UIntPtr]::Zero, [IntPtr]::Zero)
    if ($value.ToString() -cne $Expected) { throw "Wrong selected target: $value, expected $Expected" }
    Start-Sleep -Milliseconds 250
}

function Open-ContextMenu {
    param([IntPtr]$Owner, [uint32]$ProcessId, [IntPtr]$Point, [string]$ImageBase, [string[]]$Expected)
    [void][Capture]::PostMessage($Owner, 0x7b, [UIntPtr]$Owner.ToInt64(), $Point)
    $popup = Get-WindowHandle $ProcessId '#32768'
    Start-Sleep -Milliseconds 450
    $menu = [Capture]::SendMessage($popup, 0x1e1, [UIntPtr]::Zero, [IntPtr]::Zero)
    $items = [ordered]@{}
    for ($i = 0; $i -lt [Capture]::GetMenuItemCount($menu); $i++) {
        $label = [Text.StringBuilder]::new(100)
        if ([Capture]::GetMenuString($menu, $i, $label, 100, 0x400)) {
            $items[$label.ToString()] = [Capture]::GetMenuItemID($menu, $i)
        }
    }
    Save-WindowImage $popup $ImageBase | Out-Null
    $items.GetEnumerator() | ForEach-Object { "$($_.Value) $($_.Key)" } |
        Set-Content -LiteralPath "$ImageBase-controls.txt"
    foreach ($label in $Expected) {
        if (!$items.Contains($label)) { throw "Missing menu item $label in $($items.Keys)" }
    }
    return $items
}

function Close-ContextMenu([IntPtr]$Main) {
    [void][Capture]::PostMessage($Main, 0x1f, [UIntPtr]::Zero, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 250
}

# Network actions can outlast the initial animation. Wait for the specific
# state that accepts the next command, reporting all visible controls on timeout.
function Wait-WindowText {
    param(
        [Parameter(Mandatory)][IntPtr]$Handle,
        [Parameter(Mandatory)][string[]]$Expected,
        [string]$Failure,
        [int]$TimeoutSeconds = 10
    )
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        $tree = [Capture]::Tree($Handle)
        if ($Failure -and $tree.Contains($Failure)) { throw $tree }
        $ready = $true
        foreach ($text in $Expected) {
            if (!$tree.Contains($text)) { $ready = $false; break }
        }
        if ($ready) { return }
        Start-Sleep -Milliseconds 80
    } while ($timer.Elapsed.TotalSeconds -lt $TimeoutSeconds)
    throw "Timed out waiting for $($Expected -join ', ') in window $Handle. Last controls: $tree"
}

function Save-WindowImage([IntPtr]$handle, [string]$Name) {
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

function Save-ScenarioImage([IntPtr]$Handle, [string]$Name, [switch]$NoRedraw, [switch]$Settle) {
    if (!$NoRedraw) {
        [void][Capture]::RedrawWindow($Handle, [IntPtr]::Zero, [IntPtr]::Zero, 0x581)
    }
    if ($Settle) { Start-Sleep -Milliseconds 350 }
    Save-WindowImage $Handle $Name
}

function Stop-CaptureWindow([Diagnostics.Process]$App) {
    if (!$App) { return }
    try {
        # Nested jump editors must close before the connection form and main window.
        for ($i = 0; !$App.HasExited -and $i -lt 12; $i++) {
            $form = [Capture]::Find($App.Id, 'SftPier.Form')
            if ($form -eq [IntPtr]::Zero) { break }
            [void][Capture]::PostMessage($form, 0x10, [UIntPtr]::Zero, [IntPtr]::Zero)
            Start-Sleep -Milliseconds 100
        }
        if (!$App.HasExited) {
            $window = [Capture]::Find($App.Id, 'SftPier.Main')
            if ($window) { [void][Capture]::PostMessage($window, 0x10, [UIntPtr]::Zero, [IntPtr]::Zero) }
            if (!$App.WaitForExit(4000)) {
                $App.Kill()
                $App.WaitForExit()
                throw 'Acceptance window did not close normally.'
            }
        }
        if ($App.ExitCode -ne 0) { throw "Acceptance application exited with code $($App.ExitCode)." }
    } finally {
        $App.Dispose()
    }
}
