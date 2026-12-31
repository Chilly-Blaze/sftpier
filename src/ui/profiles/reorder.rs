//! Capture connection gestures before the report control enters its own
//! drag loop. Remote rows continue to use the native OLE drag source.
use super::{App, Row};
use crate::{
    config::Destination,
    ui::{
        ids::POLL,
        rows::{hit_row, row_bounds},
    },
    win::*,
};
use std::{
    ptr::null_mut,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const HOLD: Duration = Duration::from_millis(320);
const SCROLL: Duration = Duration::from_millis(110);
const MODIFIERS: usize = 0x0004 | 0x0008; // MK_SHIFT | MK_CONTROL

#[derive(Clone, Copy, PartialEq)]
struct Landing {
    row: Option<usize>,
    target: Destination,
}

pub(in crate::ui) struct Reorder {
    pressed: Instant,
    scrolled: Instant,
    start: POINT,
    point: POINT,
    anchor: usize,
    sources: Vec<usize>,
    ready: bool,
    landing: Option<Landing>,
}

fn client_point(lp: LPARAM) -> POINT {
    POINT {
        x: lp as i16 as i32,
        y: (lp >> 16) as i16 as i32,
    }
}

pub(in crate::ui) unsafe fn profile_input(hwnd: HWND, msg: &MSG) -> bool {
    if msg.message != WM_LBUTTONDOWN && !(msg.message == WM_KEYDOWN && GetCapture() == hwnd) {
        return false;
    }
    let Some(cell) = state::get::<App>(hwnd) else {
        return false;
    };
    let Ok(mut app) = cell.try_borrow_mut() else {
        return false;
    };
    if app.reorder.is_some() {
        if msg.message == WM_KEYDOWN && msg.wParam == VK_ESCAPE as usize {
            app.finish_reorder(hwnd, None);
        }
        return true;
    }
    if msg.message != WM_LBUTTONDOWN
        || msg.hwnd != app.controls.list
        || msg.wParam & MODIFIERS != 0
        || app.directory.is_some()
        || app.activity.busy()
    {
        return false;
    }
    let mut point = client_point(msg.lParam);
    ClientToScreen(msg.hwnd, &mut point);
    let Some(row) = hit_row(msg.hwnd, point) else {
        return false;
    };
    if app.rows.index(row).is_none() {
        return false;
    }
    app.begin_reorder(hwnd, row, point);
    true
}

impl App {
    unsafe fn begin_reorder(&mut self, hwnd: HWND, anchor: usize, point: POINT) {
        let list = self.controls.list;
        SetFocus(list);
        let mut selection = selected(list);
        if !selection.contains(&anchor) {
            clear_selection(list);
            select(list, anchor);
            selection = vec![anchor];
        } else {
            // A Shift range may cross one or more group headings. Move only
            // the selected connections, in their current visual order.
            for &i in &selection {
                if self.rows.index(i).is_none() {
                    mark_selected(list, i, false);
                }
            }
            SendMessageW(list, LVM_SETSELECTIONMARK, 0, anchor as isize);
        }
        self.selection_changed();
        let now = Instant::now();
        SetCapture(hwnd);
        if GetCapture() == hwnd {
            self.reorder = Some(Reorder {
                pressed: now,
                scrolled: now,
                start: point,
                point,
                anchor,
                sources: selection
                    .into_iter()
                    .filter_map(|i| self.rows.index(i))
                    .collect(),
                ready: false,
                landing: None,
            });
        }
    }

    pub(in crate::ui) unsafe fn reorder_event(
        &mut self,
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> bool {
        match msg {
            WM_MOUSEMOVE | WM_LBUTTONUP => {
                let mut point = client_point(lp);
                ClientToScreen(hwnd, &mut point);
                if msg == WM_LBUTTONUP {
                    self.finish_reorder(hwnd, Some(point));
                } else if let Some(drag) = &mut self.reorder {
                    drag.point = point;
                    self.track_reorder(false);
                }
            }
            WM_TIMER if wp == POLL => self.track_reorder(true),
            WM_CANCELMODE | WM_CAPTURECHANGED | WM_RBUTTONDOWN => self.finish_reorder(hwnd, None),
            WM_ACTIVATE if wp as u16 == WA_INACTIVE as u16 => {
                self.finish_reorder(hwnd, None);
                return false;
            }
            // Keep the row map fixed until the store checks the original snapshot.
            WM_ACTIVATE | WM_COMMAND | WM_CONTEXTMENU => {}
            _ => return false,
        }
        true
    }

    unsafe fn track_reorder(&mut self, tick: bool) {
        let Some(drag) = &mut self.reorder else {
            return;
        };
        if drag.pressed.elapsed() < HOLD {
            return;
        }
        let list = self.controls.list;
        let first = !drag.ready;
        drag.ready = true;
        if tick && drag.scrolled.elapsed() >= SCROLL && drag.moved(list) {
            drag.scroll(list);
            drag.scrolled = Instant::now();
        }
        let point = drag.point;
        let landing = self.landing(point);
        let Some(drag) = &mut self.reorder else {
            return;
        };
        if first || drag.landing != landing {
            drag.landing = landing;
            let hint = match landing.map(|l| l.target) {
                Some(Destination::Group(Some(i))) => {
                    format!("松开移入“{}”", self.profiles.groups()[i])
                }
                Some(Destination::Group(None)) => "松开移至未分组末尾".into(),
                Some(Destination::Before(i)) => {
                    format!("松开插入到“{}”之前", self.profiles.items()[i].name)
                }
                Some(Destination::After(i)) => {
                    format!("松开插入到“{}”之后", self.profiles.items()[i].name)
                }
                None => "拖到连接之间排序，拖到分组归类 · Esc 取消".into(),
            };
            self.status(&hint, MUTED);
            invalidate(list);
        }
        SetCursor(LoadCursorW(null_mut(), IDC_HAND));
    }

    unsafe fn landing(&self, point: POINT) -> Option<Landing> {
        let drag = self.reorder.as_ref()?;
        let list = self.controls.list;
        if !drag.moved(list) || PtInRect(&self.controls.list_bounds(), point) == 0 {
            return None;
        }
        let mut local = point;
        ScreenToClient(list, &mut local);
        let mut header = RECT::default();
        GetWindowRect(SendMessageW(list, LVM_GETHEADER, 0, 0) as HWND, &mut header);
        if point.y < header.bottom {
            return None;
        }
        let row = hit_row(list, point);
        let target = match row {
            Some(i) => match self.rows.get(i)? {
                Row::Group(group) => Destination::Group(Some(group)),
                Row::Item(index) if drag.sources.contains(&index) => return None,
                Row::Item(index) => {
                    let bounds = row_bounds(list, i)?;
                    if local.y < (bounds.top + bounds.bottom) / 2 {
                        Destination::Before(index)
                    } else {
                        Destination::After(index)
                    }
                }
            },
            None => Destination::Group(None),
        };
        Some(Landing { row, target })
    }

    unsafe fn finish_reorder(&mut self, hwnd: HWND, point: Option<POINT>) {
        if let Some(drag) = &mut self.reorder
            && let Some(point) = point
        {
            drag.point = point;
        }
        let target = point.and_then(|p| self.landing(p));
        let Some(drag) = self.reorder.take() else {
            return;
        };
        if GetCapture() == hwnd {
            ReleaseCapture();
        }
        if drag.ready {
            SetCursor(LoadCursorW(null_mut(), IDC_ARROW));
        }
        let list = self.controls.list;
        invalidate(list);
        if drag.pressed.elapsed() >= HOLD
            && let Some(landing) = target
        {
            self.move_profiles(hwnd, &drag.sources, landing.target);
            return;
        }
        if point.is_some() && !drag.moved(list) && drag.sources.len() > 1 {
            clear_selection(list);
            select(list, drag.anchor);
            self.selection_changed();
        }
        if drag.ready {
            self.profile_hint();
        }
    }
}

impl Reorder {
    unsafe fn moved(&self, list: HWND) -> bool {
        let distance = scale(list, 4);
        (self.point.x - self.start.x).abs() >= distance
            || (self.point.y - self.start.y).abs() >= distance
    }

    unsafe fn scroll(&self, list: HWND) {
        let mut client = RECT::default();
        GetClientRect(list, &mut client);
        let mut point = self.point;
        ScreenToClient(list, &mut point);
        if PtInRect(&client, point) == 0 {
            return;
        }
        let first = SendMessageW(list, LVM_GETTOPINDEX, 0, 0) as usize;
        let Some(row) = row_bounds(list, first) else {
            return;
        };
        let height = row.bottom - row.top;
        let edge = scale(list, 8);
        let delta = if point.y < row.top + edge {
            -height
        } else if point.y >= client.bottom - edge {
            height
        } else {
            return;
        };
        SendMessageW(list, LVM_SCROLL, 0, delta as isize);
    }

    pub(in crate::ui) fn marks(&self, row: usize) -> bool {
        self.landing.is_some_and(|landing| landing.row == Some(row))
    }

    pub(in crate::ui) unsafe fn paint(&self, list: HWND, dc: HDC, row: usize) {
        let Some(landing) = self.landing.filter(|l| l.row == Some(row)) else {
            return;
        };
        let Some(mut bounds) = row_bounds(list, row) else {
            return;
        };
        let width = scale(list, 2);
        match landing.target {
            Destination::Before(_) => bounds.bottom = bounds.top + width,
            Destination::After(_) => bounds.top = bounds.bottom - width,
            Destination::Group(_) => {
                let brush = CreateSolidBrush(ROSE);
                FrameRect(dc, &bounds, brush);
                DeleteObject(brush);
                return;
            }
        }
        fill(dc, &bounds, ROSE);
    }
}
