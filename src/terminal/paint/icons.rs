//! Owner-drawn terminal controls use the same palette as the title strip.
use super::{ACCENT, HEADER};
use crate::{terminal::toolbar::*, win::*};
use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::*, WindowsAndMessaging::*},
};

pub(super) unsafe fn prompt(dc: HDC, hwnd: HWND, x: i32, y: i32) {
    let s = |n| scale(hwnd, n);
    let pen = CreatePen(PS_SOLID, s(2), ACCENT);
    let old = SelectObject(dc, pen);
    MoveToEx(dc, x, y - s(5), null_mut());
    LineTo(dc, x + s(5), y);
    LineTo(dc, x, y + s(5));
    MoveToEx(dc, x + s(8), y + s(5), null_mut());
    LineTo(dc, x + s(15), y + s(5));
    SelectObject(dc, old);
    DeleteObject(pen);
}

pub(crate) unsafe fn draw_button(item: &DRAWITEMSTRUCT) {
    let hwnd = item.hwndItem;
    let s = |n| scale(hwnd, n);
    let dc = item.hDC;
    let mut rect = item.rcItem;
    let x = rect.right / 2;
    let y = rect.bottom / 2;
    let pressed = item.itemState & (ODS_SELECTED | ODS_FOCUS) != 0;
    let id = item.CtlID as u16;
    if id == OPEN {
        fill(dc, &rect, CANVAS);
        rounded(
            dc,
            rect,
            s(9),
            if pressed { BLUSH } else { PANEL },
            if pressed { ROSE } else { BORDER },
        );
        prompt(dc, hwnd, x - s(28), y);
        rect.left += s(24);
        let font = SendMessageW(hwnd, WM_GETFONT, 0, 0) as HFONT;
        paint_text(
            dc,
            &mut rect,
            "终端",
            font,
            INK,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        return;
    }
    let active = GetWindowLongPtrW(hwnd, GWLP_USERDATA) != 0;
    let ink = if active || pressed { ACCENT } else { MUTED };
    fill(dc, &rect, HEADER);
    if active || pressed {
        rounded(
            dc,
            rect,
            s(8),
            rgb(0xf8, 0xda, 0xe4),
            if pressed { ROSE } else { rgb(0xf8, 0xda, 0xe4) },
        );
    }
    draw_icon(hwnd, dc, id, x, y, ink);
}

unsafe fn draw_icon(hwnd: HWND, dc: HDC, id: u16, x: i32, y: i32, ink: u32) {
    let s = |n| scale(hwnd, n);
    let pen = CreatePen(PS_SOLID, s(1), ink);
    let old = SelectObject(dc, pen);
    let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
    match id {
        FIND => {
            Ellipse(dc, x - s(7), y - s(7), x + s(4), y + s(4));
            MoveToEx(dc, x + s(2), y + s(2), null_mut());
            LineTo(dc, x + s(8), y + s(8));
        }
        PREVIOUS | NEXT => {
            let dy = if id == PREVIOUS { s(3) } else { -s(3) };
            MoveToEx(dc, x - s(6), y + dy, null_mut());
            LineTo(dc, x, y - dy);
            LineTo(dc, x + s(6), y + dy);
        }
        CLOSE => {
            for dx in [-s(5), s(5)] {
                MoveToEx(dc, x - dx, y - s(5), null_mut());
                LineTo(dc, x + dx, y + s(5));
            }
        }
        COPY_ALL => {
            MoveToEx(dc, x - s(4), y + s(4), null_mut());
            LineTo(dc, x - s(7), y + s(4));
            LineTo(dc, x - s(7), y - s(7));
            LineTo(dc, x + s(3), y - s(7));
            LineTo(dc, x + s(3), y - s(4));
            RoundRect(dc, x - s(4), y - s(4), x + s(7), y + s(8), s(3), s(3));
        }
        TRIM => {
            for sign in [-1, 1] {
                let cy = y + sign * s(4);
                Ellipse(dc, x - s(8), cy - s(3), x - s(2), cy + s(3));
                MoveToEx(dc, x - s(3), y + sign * s(2), null_mut());
                LineTo(dc, x + s(8), y - sign * s(6));
            }
        }
        RESET => {
            Arc(
                dc,
                x - s(7),
                y - s(7),
                x + s(7),
                y + s(7),
                x - s(7),
                y + s(3),
                x - s(7),
                y - s(3),
            );
            MoveToEx(dc, x - s(7), y - s(7), null_mut());
            LineTo(dc, x - s(7), y - s(2));
            LineTo(dc, x - s(1), y - s(2));
        }
        RIGHT | BOTTOM => {
            let edge = RECT {
                left: x - s(8),
                right: x + s(8),
                top: y - s(6),
                bottom: y + s(6),
            };
            RoundRect(dc, edge.left, edge.top, edge.right, edge.bottom, s(3), s(3));
            let mut inset = edge;
            InflateRect(&mut inset, -s(2), -s(2));
            if id == RIGHT {
                inset.left = x + s(2);
            } else {
                inset.top = y + s(1);
            }
            fill(dc, &inset, ink);
        }
        HIDE => {
            MoveToEx(dc, x - s(6), y, null_mut());
            LineTo(dc, x + s(6), y);
        }
        _ => {}
    }
    SelectObject(dc, old_brush);
    SelectObject(dc, old);
    DeleteObject(pen);
}
