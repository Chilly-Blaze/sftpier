//! Restore the original file-window bounds when the terminal is hidden.
use super::{BOTTOM, HIDE, OPEN, RIGHT, window};
use crate::{config::Profile, win::*};
use std::{path::Path, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Input::KeyboardAndMouse::SetFocus, WindowsAndMessaging::*},
};

mod divider;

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
            self.view = window::create(hwnd, profile, base);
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
