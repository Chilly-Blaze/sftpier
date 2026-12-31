use super::{BOTTOM, HIDE, OPEN, RIGHT, VIEW, View};
use crate::{config::Profile, win::*};
use std::{cell::RefCell, path::Path, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const MK_LBUTTON: WPARAM = 0x0001;

#[derive(Clone, Copy, Default, PartialEq)]
enum Side {
    #[default]
    Right,
    Bottom,
}

impl Side {
    fn extent(self, rect: RECT) -> i32 {
        match self {
            Self::Right => rect.right - rect.left,
            Self::Bottom => rect.bottom - rect.top,
        }
    }

    fn shorten(self, rect: &mut RECT, amount: i32) {
        match self {
            Self::Right => rect.right -= amount,
            Self::Bottom => rect.bottom -= amount,
        }
    }

    fn axis(self, point: POINT) -> i32 {
        match self {
            Self::Right => point.x,
            Self::Bottom => point.y,
        }
    }
}

struct Expansion {
    original: RECT,
    expanded: RECT,
    // Dragging the divider changes the pane width, not the size to restore.
    original_share: f32,
    pane_share: f32,
}

pub(crate) struct Dock {
    return_focus: HWND,
    open: HWND,
    view: HWND,
    connected: bool,
    side: Side,
    // Additional space relative to the file window before expansion.
    ratios: [f32; 2],
    expansion: Option<Expansion>,
    drag_offset: Option<i32>,
}

impl Dock {
    pub unsafe fn new(parent: HWND, return_focus: HWND) -> Self {
        Self {
            return_focus,
            open: child(
                parent,
                "BUTTON",
                "终端",
                WS_TABSTOP | BS_OWNERDRAW as u32,
                0,
                OPEN,
            ),
            view: null_mut(),
            connected: false,
            side: Side::Right,
            ratios: [0.5; 2],
            expansion: None,
            drag_offset: None,
        }
    }

    pub fn is_connected(&self) -> bool {
        self.connected
    }

    pub unsafe fn set_connected(&mut self, hwnd: HWND, connected: bool) {
        self.connected = connected;
        if !connected && !self.view.is_null() {
            self.collapse(hwnd);
            DestroyWindow(self.view);
            self.view = null_mut();
        }
        ShowWindow(self.open, if connected { SW_SHOWNA } else { SW_HIDE });
    }

    pub unsafe fn command(&mut self, hwnd: HWND, id: u16, profile: &Profile, base: &Path) {
        if !self.connected || (id != OPEN && self.expansion.is_none()) {
            return;
        }
        let side = match id {
            RIGHT => Side::Right,
            BOTTOM => Side::Bottom,
            _ => self.side,
        };
        if self.expansion.is_some() && (id == HIDE || id == OPEN) {
            ShowWindow(self.view, SW_HIDE);
            self.collapse(hwnd);
            ShowWindow(self.open, SW_SHOWNA);
            SetFocus(self.return_focus);
            return;
        }
        if self.view.is_null() {
            self.view = child(
                hwnd,
                "SftPier.Terminal",
                "终端",
                WS_TABSTOP | WS_CLIPCHILDREN,
                0,
                VIEW,
            );
            let view = Box::new(RefCell::new(View::new(self.view, profile, base)));
            SetWindowLongPtrW(self.view, GWLP_USERDATA, Box::into_raw(view) as isize);
        }
        if self.expansion.is_none() || side != self.side {
            self.expand(hwnd, side);
            for (id, active) in [(RIGHT, side == Side::Right), (BOTTOM, side == Side::Bottom)] {
                let button = GetDlgItem(self.view, id.into());
                SetWindowLongPtrW(button, GWLP_USERDATA, active as isize);
                invalidate(button);
            }
        }
        ShowWindow(self.open, SW_HIDE);
        ShowWindow(self.view, SW_SHOWNA);
        SetFocus(self.view);
    }

    unsafe fn collapse(&mut self, hwnd: HWND) {
        if self.expansion.is_some() {
            let (mut placement, _, frame) = normal_bounds(hwnd);
            placement.rcNormalPosition = self.unexpanded(hwnd, placement.rcNormalPosition, frame);
            SetWindowPlacement(hwnd, &placement);
        }
    }

    unsafe fn unexpanded(&mut self, hwnd: HWND, mut rect: RECT, frame: RECT) -> RECT {
        self.end_drag(hwnd);
        let Some(old) = self.expansion.take() else {
            return rect;
        };
        // Restore exactly, including any move made to fit the monitor. A
        // user move or resize while open instead becomes the new baseline.
        if rect.left == old.expanded.left
            && rect.top == old.expanded.top
            && rect.right == old.expanded.right
            && rect.bottom == old.expanded.bottom
        {
            return old.original;
        }
        let client = self.side.extent(rect) - self.side.extent(frame);
        let restored = (client as f32 * old.original_share).round() as i32;
        self.side.shorten(&mut rect, client - restored);
        rect.right = rect.right.max(rect.left + scale(hwnd, 660));
        rect.bottom = rect.bottom.max(rect.top + scale(hwnd, 430));
        rect
    }

    unsafe fn expand(&mut self, hwnd: HWND, side: Side) {
        let (mut placement, work, frame) = normal_bounds(hwnd);
        let original = self.unexpanded(hwnd, placement.rcNormalPosition, frame);
        self.side = side;
        let base = (side.extent(original) - side.extent(frame)).max(1);
        let ratio = self.ratios[side as usize];
        let wanted = (base as f32 * ratio).round() as i32;
        let room = (side.extent(work) - side.extent(original)).max(0);
        let extra = wanted.max(self.minimum_pane(hwnd)).min(room);
        let mut expanded = original;
        side.shorten(&mut expanded, -extra);
        let dx = (work.right - expanded.right)
            .min(0)
            .max(work.left - expanded.left);
        let dy = (work.bottom - expanded.bottom)
            .min(0)
            .max(work.top - expanded.top);
        OffsetRect(&mut expanded, dx, dy);
        let original_share = base as f32 / (base + extra) as f32;
        self.expansion = Some(Expansion {
            original,
            expanded,
            original_share,
            pane_share: 1.0 - original_share,
        });
        placement.rcNormalPosition = expanded;
        SetWindowPlacement(hwnd, &placement);
    }

    unsafe fn minimum_pane(&self, hwnd: HWND) -> i32 {
        scale(hwnd, if self.side == Side::Right { 205 } else { 120 })
    }

    unsafe fn minimum_files(&self, hwnd: HWND) -> i32 {
        scale(hwnd, if self.side == Side::Right { 540 } else { 342 })
    }

    pub unsafe fn minimum(&self, hwnd: HWND) -> POINT {
        let mut size = POINT {
            x: scale(hwnd, 660),
            y: scale(hwnd, 430),
        };
        if self.expansion.is_some() {
            let (_, work, frame) = normal_bounds(hwnd);
            let min = self.minimum_files(hwnd) + self.minimum_pane(hwnd) + self.side.extent(frame);
            match self.side {
                Side::Right => size.x = min.min(self.side.extent(work)),
                Side::Bottom => size.y = min.min(self.side.extent(work)),
            }
        }
        size
    }

    pub unsafe fn files(&self, hwnd: HWND) -> RECT {
        let mut rect = RECT::default();
        GetClientRect(hwnd, &mut rect);
        if let Some(active) = &self.expansion {
            let total = self.side.extent(rect);
            let space = (total - self.minimum_files(hwnd)).max(1);
            let ratio = self.ratios[self.side as usize];
            let share = if IsZoomed(hwnd) != 0 {
                ratio / (1.0 + ratio)
            } else {
                active.pane_share
            };
            let pane = (total as f32 * share).round() as i32;
            self.side
                .shorten(&mut rect, pane.max(self.minimum_pane(hwnd)).min(space));
        }
        rect
    }

    pub unsafe fn layout(
        &self,
        hwnd: HWND,
        filtering: bool,
        placements: &mut Vec<Placement>,
    ) -> RECT {
        let files = self.files(hwnd);
        let s = |n| scale(hwnd, n);
        if self.expansion.is_some() {
            let mut client = RECT::default();
            GetClientRect(hwnd, &mut client);
            let (x, y) = match self.side {
                Side::Right => (files.right, s(22)),
                Side::Bottom => (s(28), files.bottom + s(2)),
            };
            placements.push((
                self.view,
                x,
                y,
                (client.right - s(28) - x).max(1),
                (client.bottom - s(18) - y).max(1),
            ));
        } else if self.connected {
            let right = files.right - s(if filtering { 332 } else { 28 });
            placements.push((self.open, right - s(94), s(25), s(94), s(35)));
        }
        files
    }

    unsafe fn divider(&self, hwnd: HWND) -> RECT {
        let mut files = self.files(hwnd);
        let s = |n| scale(hwnd, n);
        match self.side {
            Side::Right => {
                files.left = files.right - s(27);
                files.right -= s(1);
                files.top = s(22);
                files.bottom -= s(18);
            }
            Side::Bottom => {
                files.top = files.bottom - s(17);
                files.bottom += s(1);
                files.left = s(28);
                files.right -= s(28);
            }
        }
        files
    }

    pub unsafe fn draw_grip(&self, hwnd: HWND, dc: HDC) {
        if self.expansion.is_none() {
            return;
        }
        let bar = self.divider(hwnd);
        let x = (bar.left + bar.right) / 2;
        let y = (bar.top + bar.bottom) / 2;
        let short = scale(hwnd, 2);
        let long = scale(hwnd, 21);
        let (w, h) = if self.side == Side::Right {
            (short, long)
        } else {
            (long, short)
        };
        let color = if self.drag_offset.is_some() {
            ROSE
        } else {
            rgb(0xe4, 0xc3, 0xce)
        };
        let pen = CreatePen(PS_SOLID, 1, color);
        let brush = CreateSolidBrush(color);
        let old_pen = SelectObject(dc, pen);
        let old_brush = SelectObject(dc, brush);
        RoundRect(dc, x - w, y - h, x + w, y + h, short * 2, short * 2);
        SelectObject(dc, old_brush);
        SelectObject(dc, old_pen);
        DeleteObject(brush);
        DeleteObject(pen);
    }

    unsafe fn end_drag(&mut self, hwnd: HWND) {
        if self.drag_offset.take().is_none() {
            return;
        }
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE);
        SetWindowLongW(hwnd, GWL_EXSTYLE, style & !(WS_EX_COMPOSITED as i32));
        if GetCapture() == hwnd {
            ReleaseCapture();
        }
    }

    pub unsafe fn mouse(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> bool {
        if self.expansion.is_none() {
            return false;
        }
        let mut point = POINT {
            x: lp as i16 as i32,
            y: (lp >> 16) as i16 as i32,
        };
        match msg {
            WM_SETCURSOR => {
                if lp as u16 != HTCLIENT as u16 {
                    return false;
                }
                GetCursorPos(&mut point);
                ScreenToClient(hwnd, &mut point);
                if PtInRect(&self.divider(hwnd), point) == 0 {
                    return false;
                }
                let cursor = if self.side == Side::Right {
                    IDC_SIZEWE
                } else {
                    IDC_SIZENS
                };
                SetCursor(LoadCursorW(null_mut(), cursor));
            }
            WM_LBUTTONDOWN if PtInRect(&self.divider(hwnd), point) != 0 => {
                self.drag_offset = Some(self.side.extent(self.files(hwnd)) - self.side.axis(point));
                // Buffer the parent and all descendants together only during a drag.
                let style = GetWindowLongW(hwnd, GWL_EXSTYLE);
                SetWindowLongW(hwnd, GWL_EXSTYLE, style | WS_EX_COMPOSITED as i32);
                SetCapture(hwnd);
            }
            // Moving child windows can itself generate WM_MOUSEMOVE.
            WM_MOUSEMOVE
                if wp & MK_LBUTTON != 0
                    && let Some(offset) = self.drag_offset =>
            {
                let mut rect = RECT::default();
                GetClientRect(hwnd, &mut rect);
                let total = self.side.extent(rect);
                let space = total - self.minimum_files(hwnd);
                if space >= self.minimum_pane(hwnd) {
                    let size = (total - self.side.axis(point) - offset)
                        .clamp(self.minimum_pane(hwnd), space);
                    if total - size == self.side.extent(self.files(hwnd)) {
                        return false;
                    }
                    let share = size as f32 / total as f32;
                    let base = if IsZoomed(hwnd) != 0 {
                        1.0 - share
                    } else {
                        let active = self.expansion.as_mut().unwrap();
                        active.pane_share = share;
                        active.original_share
                    };
                    self.ratios[self.side as usize] = share / base;
                }
            }
            WM_LBUTTONUP | WM_CANCELMODE | WM_CAPTURECHANGED if self.drag_offset.is_some() => {
                self.end_drag(hwnd);
            }
            _ => return false,
        }
        true
    }
}

// WINDOWPLACEMENT uses workspace coordinates even while maximized. Adjusting
// its restore rectangle also keeps a subsequent restore at the correct size.
unsafe fn normal_bounds(hwnd: HWND) -> (WINDOWPLACEMENT, RECT, RECT) {
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    GetWindowPlacement(hwnd, &mut placement);
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    GetMonitorInfoW(
        MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
        &mut monitor,
    );
    let mut work = monitor.rcWork;
    OffsetRect(
        &mut work,
        monitor.rcMonitor.left - monitor.rcWork.left,
        monitor.rcMonitor.top - monitor.rcWork.top,
    );
    let mut outer = RECT::default();
    let mut client = RECT::default();
    GetWindowRect(hwnd, &mut outer);
    GetClientRect(hwnd, &mut client);
    let frame = RECT {
        right: outer.right - outer.left - client.right,
        bottom: outer.bottom - outer.top - client.bottom,
        ..Default::default()
    };
    (placement, work, frame)
}
