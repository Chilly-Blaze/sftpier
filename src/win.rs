#![allow(unsafe_op_in_unsafe_fn)]

pub(crate) mod clipboard;
mod graphics;
mod icons;
mod list;
pub(crate) mod state;
mod theme;
pub(crate) use graphics::{buffered, fill, font, measure, paint_text, rounded};
pub(crate) use icons::{Icon, load_icons};
pub(crate) use list::{
    clear_selection, column, list, mark_selected, only_selected, row, select, selected,
    sort_indicator,
};
pub(crate) use theme::*;

pub(crate) mod memory;
mod shell;
pub(crate) use shell::{Ole, choose_file, select_folder};

use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Controls::*, HiDpi::*, WindowsAndMessaging::*},
};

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
    let border = if focused || primary { ROSE } else { BORDER };
    fill(item.hDC, &item.rcItem, CANVAS);
    rounded(item.hDC, item.rcItem, scale(item.hwndItem, 8), bg, border);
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
