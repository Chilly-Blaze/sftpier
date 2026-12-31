#requires -Version 7.0
# Exercise the actual release entry points. Never drive a form or migrate data.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$env:TEMP = Join-Path $root '.work/tmp'
$env:TMP = $env:TEMP
[void][IO.Directory]::CreateDirectory($env:TEMP)
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class Smoke {
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    private static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string cls, string name);
    [DllImport("user32.dll")]
    private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll")]
    public static extern bool PostMessage(IntPtr hwnd, uint message, UIntPtr wp, IntPtr lp);
    [DllImport("user32.dll")]
    private static extern IntPtr GetDlgItem(IntPtr hwnd, int id);
    public static IntPtr MainWindow(uint process) {
        IntPtr current = IntPtr.Zero;
        while ((current = FindWindowEx(IntPtr.Zero, current, "SftPier.Main", null)) != IntPtr.Zero) {
            uint owner;
            GetWindowThreadProcessId(current, out owner);
            if (owner == process && GetDlgItem(current, 100) != IntPtr.Zero) return current;
        }
        return IntPtr.Zero;
    }
}
'@

foreach ($name in 'release', 'dist') {
    $folder = Join-Path $root "target/$name"
    if (Test-Path -LiteralPath "$folder/SftPier-data") {
        throw "Cannot smoke-test $name with a legacy profile directory beside the executable."
    }
    $exe = Join-Path $folder 'sftpier.exe'
    $app = Start-Process -FilePath $exe -WorkingDirectory $root -WindowStyle Hidden -PassThru
    try {
        $window = [IntPtr]::Zero
        for ($attempt = 0; $attempt -lt 100 -and !$app.HasExited; $attempt++) {
            $window = [Smoke]::MainWindow($app.Id)
            if ($window -ne [IntPtr]::Zero) { break }
            Start-Sleep -Milliseconds 100
        }
        if ($window -eq [IntPtr]::Zero) { throw "$name did not create its connection list." }
        Start-Sleep -Milliseconds 800
        if (![Smoke]::PostMessage($window, 0x10, [UIntPtr]::Zero, [IntPtr]::Zero) -or
            !$app.WaitForExit(5000) -or $app.ExitCode -ne 0) {
            throw "$name failed to close cleanly."
        }
        Write-Output "$name startup and shutdown passed."
    } finally {
        if (!$app.HasExited) { $app.Kill(); $app.WaitForExit() }
        $app.Dispose()
    }
}
