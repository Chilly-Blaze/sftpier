//! Common GDI drawing. The caller owns the target DC and every font passed
//! to it. Temporary bitmaps, pens and brushes stay within a drawing call.
use super::{scale, wide};
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*};

pub(crate) unsafe fn measure(hwnd: HWND, font: HFONT, text: &str) -> SIZE {
    let dc = GetDC(hwnd);
    let old = SelectObject(dc, font);
    let mut extent = SIZE::default();
    let units = wide(text);
    GetTextExtentPoint32W(dc, units.as_ptr(), units.len() as i32 - 1, &mut extent);
    SelectObject(dc, old);
    ReleaseDC(hwnd, dc);
    extent
}

/// The render callback always receives a local rectangle starting at (0,0).
/// Restore the selected bitmap before releasing it, even for owner-draw DCs.
pub(crate) unsafe fn buffered(target: HDC, rect: RECT, render: &mut dyn FnMut(HDC, RECT)) {
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width <= 0 || height <= 0 {
        return;
    }
    let dc = CreateCompatibleDC(target);
    if dc.is_null() {
        return;
    }
    let bitmap = CreateCompatibleBitmap(target, width, height);
    if !bitmap.is_null() {
        let old = SelectObject(dc, bitmap);
        render(
            dc,
            RECT {
                right: width,
                bottom: height,
                ..Default::default()
            },
        );
        BitBlt(
            target, rect.left, rect.top, width, height, dc, 0, 0, SRCCOPY,
        );
        SelectObject(dc, old);
        DeleteObject(bitmap);
    }
    DeleteDC(dc);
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

pub(crate) unsafe fn rounded(dc: HDC, rect: RECT, radius: i32, bg: u32, border: u32) {
    let pen = CreatePen(PS_SOLID, 1, border);
    let brush = CreateSolidBrush(bg);
    let old_pen = SelectObject(dc, pen);
    let old_brush = SelectObject(dc, brush);
    RoundRect(
        dc,
        rect.left,
        rect.top,
        rect.right,
        rect.bottom,
        radius,
        radius,
    );
    SelectObject(dc, old_pen);
    SelectObject(dc, old_brush);
    DeleteObject(brush);
    DeleteObject(pen);
}
