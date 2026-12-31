// Native window and control inspection for capture.ps1 only.
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class Capture {
    public delegate bool EnumProc(IntPtr hwnd, IntPtr state);
    [StructLayout(LayoutKind.Sequential)]
    public struct Rect { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)]
    struct Point { public int X, Y; }
    [DllImport("user32.dll")] static extern bool ScreenToClient(IntPtr h, ref Point point);
    public static IntPtr ClientPoint(IntPtr window, int x, int y) {
        var point = new Point { X = x, Y = y };
        if (!ScreenToClient(window, ref point)) throw new InvalidOperationException("ScreenToClient");
        return new IntPtr((point.X & 0xffff) | (point.Y << 16));
    }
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
    [DllImport("user32.dll")] public static extern int GetMenuItemCount(IntPtr menu);
    [DllImport("user32.dll")] public static extern int GetMenuItemID(IntPtr menu, int index);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    public static extern int GetMenuString(IntPtr menu, int pos, StringBuilder text, int size, uint flags);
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
