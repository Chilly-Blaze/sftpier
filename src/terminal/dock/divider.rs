//! Divider hit-testing, pointer capture and resize while docked.
use super::{Dock, Side};
use crate::win::*;
use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const MK_LBUTTON: WPARAM = 0x0001;

impl Dock {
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
        let grip = RECT {
            left: x - w,
            top: y - h,
            right: x + w,
            bottom: y + h,
        };
        rounded(dc, grip, short * 2, color, color);
    }

    pub(super) unsafe fn end_drag(&mut self, hwnd: HWND) {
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
