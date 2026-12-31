// Read report rows through the native ListView accessibility provider.
// No synthetic input outside the test window or cross-process pointers.
using System;
using System.Runtime.InteropServices;
using Accessibility;

public sealed class ListRows {
    [DllImport("oleacc.dll", PreserveSig = false)]
    static extern void AccessibleObjectFromWindow(IntPtr window, uint id, ref Guid iid,
        [MarshalAs(UnmanagedType.Interface)] out IAccessible list);

    readonly IAccessible list;
    readonly int child;
    public readonly int Top, Height;

    ListRows(IAccessible list, int child) {
        this.list = list;
        this.child = child;
        list.accLocation(out _, out Top, out _, out Height, child);
    }

    public void Select(bool add) {
        // SELFLAG_ADDSELECTION / SELFLAG_TAKESELECTION
        list.accSelect(add ? 8 : 2, child);
    }

    public static ListRows Find(IntPtr window, string name) {
        Guid iid = typeof(IAccessible).GUID;
        AccessibleObjectFromWindow(window, 0xfffffffc, ref iid, out IAccessible list);
        int count = list.accChildCount;
        for (int i = 1; i <= count; i++) {
            if (list.get_accName(i) == name) return new ListRows(list, i);
        }
        throw new InvalidOperationException($"Missing row '{name}' among {count} entries.");
    }
}
