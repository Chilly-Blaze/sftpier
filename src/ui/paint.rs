//! Owner-draw notifications are synchronous during layout. Only read child
//! window data until the caller has obtained an App borrow.
use super::{App, drag::Target, ids::*, metrics::draw_metrics, rows::Row, transfers::FULL};
use crate::{terminal, win::*};
use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::*, WindowsAndMessaging::*},
};

pub(super) unsafe fn status_brush(status: HWND, dc: HDC) -> LRESULT {
    SetTextColor(dc, GetWindowLongPtrW(status, GWLP_USERDATA) as u32);
    SetBkColor(dc, CANVAS);
    SetDCBrushColor(dc, CANVAS);
    GetStockObject(DC_BRUSH) as isize
}

pub(super) unsafe fn draw_item(item: &DRAWITEMSTRUCT) -> bool {
    if item.CtlID == u32::from(PROGRESS) {
        let mut bar = item.rcItem;
        let progress = GetWindowLongPtrW(item.hwndItem, GWLP_USERDATA) as i32;
        bar.right = bar.right * progress / FULL as i32;
        fill(item.hDC, &bar, ROSE);
        bar.left = bar.right;
        bar.right = item.rcItem.right;
        fill(item.hDC, &bar, BLUSH);
        return true;
    }
    if item.CtlID == u32::from(CLOSE_FILTER) {
        let focused = item.itemState & (ODS_SELECTED | ODS_FOCUS) != 0;
        fill(item.hDC, &item.rcItem, if focused { BLUSH } else { PANEL });
        let font = SendMessageW(item.hwndItem, WM_GETFONT, 0, 0) as HFONT;
        paint_text(
            item.hDC,
            &mut item.rcItem.clone(),
            "×",
            font,
            INK,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        return true;
    }
    if item.CtlType == ODT_BUTTON {
        if item.CtlID == u32::from(terminal::OPEN) {
            terminal::draw_button(item);
        } else {
            draw_button(item, matches!(item.CtlID as u16, ADD | CONNECT));
        }
        return true;
    }
    if item.CtlID == u32::from(MONITOR) {
        draw_metrics(item);
        return true;
    }
    false
}

impl App {
    pub(super) unsafe fn custom_draw(&self, draw: &mut NMLVCUSTOMDRAW) -> Option<LRESULT> {
        match draw.nmcd.dwDrawStage {
            CDDS_PREPAINT => Some(CDRF_NOTIFYITEMDRAW as isize),
            CDDS_ITEMPREPAINT => {
                let row = draw.nmcd.dwItemSpec;
                draw.clrText = INK;
                draw.clrTextBk = if self.drag.target == Target::Folder(row)
                    || matches!(self.rows.get(row), Some(Row::Group(_)))
                {
                    BLUSH
                } else {
                    self.rows.background(row)
                };
                let feedback = self.reorder.as_ref().is_some_and(|drag| drag.marks(row));
                let flags = if feedback {
                    CDRF_NEWFONT | CDRF_NOTIFYPOSTPAINT
                } else {
                    CDRF_NEWFONT
                };
                Some(flags as isize)
            }
            CDDS_ITEMPOSTPAINT => {
                if let Some(drag) = &self.reorder {
                    drag.paint(self.controls.list, draw.nmcd.hdc, draw.nmcd.dwItemSpec);
                }
                None
            }
            _ => None,
        }
    }

    pub(super) unsafe fn paint(&self, hwnd: HWND) {
        let mut paint = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut paint);
        fill(dc, &paint.rcPaint, CANVAS);
        let s = |n| scale(hwnd, n);
        let client = self.terminal.files(hwnd);
        self.terminal.draw_grip(hwnd, dc);
        if self.filtering {
            let filter = RECT {
                left: client.right - s(320),
                top: s(23),
                right: client.right - s(28),
                bottom: s(62),
            };
            rounded(dc, filter, s(39), PANEL, ROSE);
        }
        let mut title = RECT {
            left: s(28),
            top: s(22),
            right: if self.filtering {
                client.right - s(330)
            } else {
                client.right - s(28)
            },
            bottom: s(67),
        };
        let remote = self.directory.is_some();
        paint_text(
            dc,
            &mut title,
            if remote {
                "远程文件"
            } else {
                "连接管理"
            },
            self.controls.title,
            INK,
            DT_SINGLELINE | DT_VCENTER,
        );
        let mut subtitle = RECT {
            left: s(30),
            top: s(68),
            right: if remote { s(196) } else { s(150) },
            bottom: s(92),
        };
        paint_text(
            dc,
            &mut subtitle,
            if remote {
                self.session
                    .as_ref()
                    .map_or("", |s| s.profile.name.as_str())
            } else {
                "SSH / SFTP"
            },
            self.controls.normal,
            MUTED,
            DT_SINGLELINE | DT_VCENTER,
        );
        let mut bounds = self.controls.list_bounds();
        MapWindowPoints(null_mut(), hwnd, (&mut bounds as *mut RECT).cast(), 2);
        fill(dc, &bounds, PANEL);
        if self.drag.target != Target::Outside {
            InflateRect(&mut bounds, 2, 2);
            let brush = CreateSolidBrush(ROSE);
            FrameRect(dc, &bounds, brush);
            DeleteObject(brush);
        }
        EndPaint(hwnd, &paint);
    }
}
