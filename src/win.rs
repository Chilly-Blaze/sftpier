#![allow(unsafe_op_in_unsafe_fn)]

use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Controls::*, HiDpi::*, WindowsAndMessaging::*},
};

pub const CANVAS: u32 = rgb(0xff, 0xf9, 0xfa);
pub const PANEL: u32 = rgb(0xff, 0xff, 0xff);
pub const BORDER: u32 = rgb(0xf3, 0xd9, 0xe0);
pub const ROSE: u32 = rgb(0xd9, 0x6b, 0x8b);
pub const BLUSH: u32 = rgb(0xfc, 0xe8, 0xee);
pub const INK: u32 = rgb(0x2d, 0x22, 0x26);
pub const MUTED: u32 = rgb(0x7a, 0x66, 0x6d);
pub const STATUS_TEXT_SUCCESS: u32 = rgb(0x27, 0x74, 0x59);
pub const FAILURE: u32 = rgb(0xa7, 0x34, 0x48);

pub const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}

pub fn blend(from: u32, to: u32, amount: f32) -> u32 {
    let channel = |shift: u32| {
        let a = ((from >> shift) & 255) as f32;
        let b = ((to >> shift) & 255) as f32;
        ((a + (b - a) * amount).round() as u32) << shift
    };
    channel(0) | channel(8) | channel(16)
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub unsafe fn instance() -> HINSTANCE {
    GetModuleHandleW(null())
}

pub fn error(owner: HWND, message: &str) {
    unsafe {
        MessageBoxW(
            owner,
            wide(message).as_ptr(),
            wide("轻栈 · SftPier").as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

/// Destructive or disruptive actions always default to the negative answer.
pub unsafe fn confirm(owner: HWND, title: &str, message: &str, icon: u32) -> bool {
    MessageBoxW(
        owner,
        wide(message).as_ptr(),
        wide(title).as_ptr(),
        MB_YESNO | icon | MB_DEFBUTTON2,
    ) == IDYES
}

pub unsafe fn child(parent: HWND, class: &str, label: &str, style: u32, ex: u32, id: u16) -> HWND {
    let hwnd = CreateWindowExW(
        ex,
        wide(class).as_ptr(),
        wide(label).as_ptr(),
        WS_CHILD | style,
        0,
        0,
        0,
        0,
        parent,
        id as usize as HMENU,
        instance(),
        null(),
    );
    assert!(!hwnd.is_null(), "Unable to create Win32 control {class}");
    hwnd
}

pub unsafe fn label(hwnd: HWND, value: &str) {
    SetWindowTextW(hwnd, wide(value).as_ptr());
}

pub unsafe fn text(hwnd: HWND) -> String {
    let mut buf = vec![0; GetWindowTextLengthW(hwnd) as usize + 1];
    let count = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..count as usize])
}

pub unsafe fn configure(hwnd: HWND) {
    let corner = DWMWCP_ROUND;
    DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE as u32,
        &corner as *const _ as _,
        4,
    );
    DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR as u32, &BORDER as *const _ as _, 4);
    DwmSetWindowAttribute(
        hwnd,
        DWMWA_CAPTION_COLOR as u32,
        &CANVAS as *const _ as _,
        4,
    );
    DwmSetWindowAttribute(hwnd, DWMWA_TEXT_COLOR as u32, &INK as *const _ as _, 4);
}

pub unsafe fn scale(hwnd: HWND, px: i32) -> i32 {
    let dpi = GetDpiForWindow(hwnd).max(96) as i32;
    (px * dpi + 48) / 96
}

pub unsafe fn font(hwnd: HWND, size: i32, weight: i32) -> HFONT {
    CreateFontW(
        -scale(hwnd, size),
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        DEFAULT_PITCH as u32,
        wide("Segoe UI").as_ptr(),
    )
}

pub unsafe fn fill(dc: HDC, rect: &RECT, color: u32) {
    let brush = CreateSolidBrush(color);
    FillRect(dc, rect, brush);
    DeleteObject(brush);
}

pub unsafe fn paint_text(
    dc: HDC,
    rect: &mut RECT,
    text: &str,
    font: HFONT,
    color: u32,
    format: u32,
) {
    let prior = SelectObject(dc, font);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, color);
    DrawTextW(
        dc,
        wide(text).as_ptr(),
        -1,
        rect,
        format | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
    SelectObject(dc, prior);
}

pub unsafe fn list(parent: HWND, id: u16) -> HWND {
    let list = child(
        parent,
        "SysListView32",
        "",
        WS_TABSTOP | LVS_REPORT | LVS_SHOWSELALWAYS,
        0,
        id,
    );
    let flags = LVS_EX_DOUBLEBUFFER | LVS_EX_FULLROWSELECT | LVS_EX_LABELTIP;
    SendMessageW(
        list,
        LVM_SETEXTENDEDLISTVIEWSTYLE,
        flags as usize,
        flags as isize,
    );
    SendMessageW(list, LVM_SETBKCOLOR, 0, PANEL as isize);
    SendMessageW(list, LVM_SETTEXTBKCOLOR, 0, PANEL as isize);
    list
}

pub unsafe fn selected(list: HWND) -> Vec<usize> {
    let mut selection = Vec::new();
    let mut index = -1isize;
    loop {
        index = SendMessageW(
            list,
            LVM_GETNEXTITEM,
            index as usize,
            LVNI_SELECTED as isize,
        );
        if index < 0 {
            return selection;
        }
        selection.push(index as usize);
    }
}

pub unsafe fn select(list: HWND, index: usize) {
    let item = LVITEMW {
        stateMask: LVIS_SELECTED | LVIS_FOCUSED,
        state: LVIS_SELECTED | LVIS_FOCUSED,
        ..Default::default()
    };
    SendMessageW(list, LVM_SETITEMSTATE, index, &item as *const _ as isize);
    SendMessageW(list, LVM_ENSUREVISIBLE, index, 0);
}

pub unsafe fn button(parent: HWND, id: u16, title: &str) -> HWND {
    child(
        parent,
        "BUTTON",
        title,
        WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
        0,
        id,
    )
}

pub unsafe fn draw_button(item: &DRAWITEMSTRUCT, primary: bool) {
    let selected = item.itemState & ODS_SELECTED != 0;
    let disabled = item.itemState & ODS_DISABLED != 0;
    let focused = item.itemState & ODS_FOCUS != 0;
    let bg = if disabled {
        CANVAS
    } else if selected || focused {
        BLUSH
    } else if primary {
        rgb(0xf8, 0xdc, 0xe4)
    } else {
        PANEL
    };
    let pen = CreatePen(PS_SOLID, 1, if focused || primary { ROSE } else { BORDER });
    let brush = CreateSolidBrush(bg);
    let old_pen = SelectObject(item.hDC, pen);
    let old_brush = SelectObject(item.hDC, brush);
    let r = item.rcItem;
    fill(item.hDC, &r, CANVAS);
    let radius = scale(item.hwndItem, 8);
    RoundRect(item.hDC, r.left, r.top, r.right, r.bottom, radius, radius);
    SelectObject(item.hDC, old_pen);
    SelectObject(item.hDC, old_brush);
    DeleteObject(brush);
    DeleteObject(pen);
    let font = SendMessageW(item.hwndItem, WM_GETFONT, 0, 0) as HFONT;
    paint_text(
        item.hDC,
        &mut item.rcItem.clone(),
        &text(item.hwndItem),
        font,
        if disabled { MUTED } else { INK },
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
}

pub fn time_label(seconds: u64) -> String {
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let Some(ticks) = seconds
        .checked_add(11_644_473_600)
        .and_then(|s| s.checked_mul(10_000_000))
    else {
        return "—".to_string();
    };
    let file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    unsafe {
        let mut utc = SYSTEMTIME::default();
        let mut local = SYSTEMTIME::default();
        if FileTimeToSystemTime(&file, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTime(null(), &utc, &mut local) == 0
        {
            return "—".to_string();
        }
        format!(
            "{:04}-{:02}-{:02}  {:02}:{:02}",
            local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute
        )
    }
}

pub unsafe fn column(list: HWND, index: usize, label: &str, width: i32) {
    let mut title = wide(label);
    let col = LVCOLUMNW {
        mask: LVCF_TEXT | LVCF_WIDTH | LVCF_SUBITEM,
        cx: width,
        pszText: title.as_mut_ptr(),
        iSubItem: index as i32,
        ..Default::default()
    };
    SendMessageW(list, LVM_INSERTCOLUMNW, index, &col as *const _ as isize);
}

pub unsafe fn row(list: HWND, index: usize, cells: &[&str]) {
    for (column, text) in cells.iter().enumerate() {
        let mut value = wide(text);
        let item = LVITEMW {
            mask: LVIF_TEXT,
            iItem: index as i32,
            iSubItem: column as i32,
            pszText: value.as_mut_ptr(),
            ..Default::default()
        };
        if column == 0 {
            SendMessageW(list, LVM_INSERTITEMW, 0, &item as *const _ as isize);
        } else {
            SendMessageW(list, LVM_SETITEMTEXTW, index, &item as *const _ as isize);
        }
    }
}

pub unsafe fn animations() -> bool {
    let mut enabled = 0_i32;
    SystemParametersInfoW(
        SPI_GETCLIENTAREAANIMATION,
        0,
        &mut enabled as *mut _ as _,
        0,
    );
    enabled != 0
}

pub unsafe fn set_font(hwnd: HWND, font: HFONT) {
    SendMessageW(hwnd, WM_SETFONT, font as usize, 1);
}

pub unsafe fn invalidate(hwnd: HWND) {
    InvalidateRect(hwnd, null(), 0);
}

// Move siblings as a single operation. The parent redraws the whole group
// afterwards, so never copy pixels from the previous layout.
pub type Placement = (HWND, i32, i32, i32, i32);

pub unsafe fn place_controls(controls: &[Placement]) {
    let flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOREDRAW | SWP_NOCOPYBITS;
    let mut batch = BeginDeferWindowPos(controls.len() as i32);
    for &(control, x, y, width, height) in controls {
        if batch.is_null() {
            break;
        }
        batch = DeferWindowPos(batch, control, null_mut(), x, y, width, height, flags);
    }
    if batch.is_null() || EndDeferWindowPos(batch) == 0 {
        for &(control, x, y, width, height) in controls {
            SetWindowPos(control, null_mut(), x, y, width, height, flags);
        }
    }
}

pub unsafe fn register(name: &str, proc: WNDPROC) -> std::io::Result<()> {
    let name = wide(name);
    // Resource 1 is the application icon group in assets/sftpier.rc.
    let app_icon = |width, height| {
        LoadImageW(
            instance(),
            std::ptr::without_provenance(1),
            IMAGE_ICON,
            GetSystemMetrics(width),
            GetSystemMetrics(height),
            LR_SHARED,
        )
    };
    let class = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: proc,
        hInstance: instance(),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hIcon: app_icon(SM_CXICON, SM_CYICON),
        hIconSm: app_icon(SM_CXSMICON, SM_CYSMICON),
        lpszClassName: name.as_ptr(),
        ..Default::default()
    };
    if RegisterClassExW(&class) == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub unsafe fn choose_file(hwnd: HWND, title: &str) -> Option<std::path::PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};
    use windows_sys::Win32::UI::Controls::Dialogs::*;
    let mut path = vec![0; 32768];
    let title = wide(title);
    let mut picker = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFile: path.as_mut_ptr(),
        nMaxFile: path.len() as u32,
        lpstrTitle: title.as_ptr(),
        Flags: OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR | OFN_EXPLORER,
        ..Default::default()
    };
    if GetOpenFileNameW(&mut picker) == 0 {
        return None;
    }
    let end = path.iter().position(|c| *c == 0).unwrap_or(path.len());
    Some(PathBuf::from(OsString::from_wide(&path[..end])))
}
