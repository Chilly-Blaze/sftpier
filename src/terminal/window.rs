//! All terminal child-window creation, focus and message routing.
use super::{Fonts, MK_CONTROL, Search, View, draw_button, toolbar::*};
use crate::{
    config::Profile,
    win::{child, invalidate, register, scale, state, text},
};
use std::{cell::RefCell, path::Path, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const CLASS: &str = "SftPier.Terminal";

pub(super) unsafe fn create(hwnd: HWND, profile: &Profile, base: &Path) -> HWND {
    let window = child(hwnd, CLASS, "终端", WS_TABSTOP | WS_CLIPCHILDREN, 0, VIEW);
    state::attach(window, View::new(window, profile, base));
    window
}

impl View {
    /// Return the desired focus target after ending the mutable borrow.
    unsafe fn command(&mut self, hwnd: HWND, wp: WPARAM, lp: LPARAM) -> Option<HWND> {
        let command = wp as u16;
        match command {
            FIND | CLOSE => self.search_bar(hwnd, command == FIND),
            PREVIOUS | NEXT => self.next_match(hwnd, command == PREVIOUS),
            QUERY if (wp >> 16) as u32 == EN_CHANGE && self.search.is_some() => {
                self.search = Some(Search::new(text(lp as HWND), &self.parser));
                self.selection = None;
                invalidate(hwnd);
                return None;
            }
            COPY_ALL => self.copy_all(),
            TRIM => {
                self.pending_copy = None;
                self.viewport.trim(&mut self.parser);
                invalidate(hwnd);
            }
            RESET => {
                self.retry = Default::default();
                self.start(hwnd);
            }
            RIGHT | BOTTOM | HIDE => {
                PostMessageW(GetParent(hwnd), WM_COMMAND, wp, lp);
                return None;
            }
            _ => return None,
        }
        Some(if matches!(command, FIND | PREVIOUS | NEXT) {
            GetDlgItem(hwnd, QUERY.into())
        } else {
            hwnd
        })
    }
}

pub unsafe fn register_window() -> std::io::Result<()> {
    register(CLASS, Some(window))
}

// Translate text keys only after giving the terminal a chance to consume
// shortcuts. Dialog navigation would otherwise eat Tab, Escape and Enter.
pub unsafe fn dispatch(parent: HWND, msg: &MSG) -> bool {
    // Some Windows settings route wheel input to the focused file control
    // even when the pointer is over the terminal.
    if msg.message == WM_MOUSEWHEEL && msg.wParam & MK_CONTROL != 0 {
        let view = GetDlgItem(parent, VIEW.into());
        if !view.is_null() && msg.hwnd != view && IsWindowVisible(view) != 0 {
            let point = POINT {
                x: msg.lParam as i16 as i32,
                y: (msg.lParam >> 16) as i16 as i32,
            };
            let mut bounds = RECT::default();
            GetWindowRect(view, &mut bounds);
            if PtInRect(&bounds, point) != 0 {
                SendMessageW(view, WM_MOUSEWHEEL, msg.wParam, msg.lParam);
                return true;
            }
        }
    }
    let id = GetDlgCtrlID(msg.hwnd);
    if id == QUERY as i32 && msg.message == WM_KEYDOWN {
        let command = match msg.wParam as u16 {
            VK_ESCAPE => CLOSE,
            VK_RETURN if GetKeyState(VK_SHIFT as i32) < 0 => PREVIOUS,
            VK_RETURN => NEXT,
            VK_F if GetKeyState(VK_CONTROL as i32) < 0 => FIND,
            _ => return false,
        };
        SendMessageW(GetParent(msg.hwnd), WM_COMMAND, command.into(), 0);
        return true;
    }
    if id != VIEW as i32 {
        return false;
    }
    if matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
        if DispatchMessageW(msg) == 0 {
            TranslateMessage(msg);
        }
    } else {
        TranslateMessage(msg);
        DispatchMessageW(msg);
    }
    true
}

unsafe extern "system" fn window(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_CLOSE {
        // The dock owns the child window. Close only hides its live session.
        PostMessageW(GetParent(hwnd), WM_COMMAND, HIDE.into(), 0);
        return 0;
    }
    if msg == WM_DRAWITEM && lp != 0 {
        draw_button(&*(lp as *const DRAWITEMSTRUCT));
        return 1;
    }

    state::route(hwnd, msg, wp, lp, handle)
}

// Keep calls which can synchronously change focus or capture outside the
// mutable View borrow. Nested focus messages must see the new state.
unsafe fn handle(
    cell: &RefCell<View>,
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> Option<LRESULT> {
    match msg {
        WM_COMMAND => {
            let focus = cell.try_borrow_mut().ok()?.command(hwnd, wp, lp);
            if let Some(control) = focus {
                SetFocus(control);
                if wp as u16 == FIND {
                    SendMessageW(control, EM_SETSEL, 0, -1);
                }
            }
        }
        WM_KEYDOWN if search_shortcut(cell, wp) => {
            let command = if wp == VK_ESCAPE as usize {
                CLOSE
            } else {
                FIND
            };
            SendMessageW(hwnd, WM_COMMAND, command.into(), 0);
            return Some(1);
        }
        WM_LBUTTONDOWN => {
            SetFocus(hwnd);
            SetCapture(hwnd);
            cell.try_borrow_mut().ok()?.mouse(hwnd, lp, true);
            invalidate(hwnd);
        }
        WM_LBUTTONUP if GetCapture() == hwnd => {
            ReleaseCapture();
        }
        WM_RBUTTONDOWN if (lp >> 16) as i16 as i32 >= scale(hwnd, 37) => {
            SetFocus(hwnd);
            let mut view = cell.try_borrow_mut().ok()?;
            if view.selected().is_some() {
                view.copy(hwnd);
            } else {
                view.paste(hwnd);
            }
        }
        _ => return cell.try_borrow_mut().ok()?.message(hwnd, msg, wp, lp),
    }
    Some(0)
}

unsafe fn search_shortcut(cell: &RefCell<View>, wp: WPARAM) -> bool {
    match wp as u16 {
        VK_F => GetKeyState(VK_CONTROL as i32) < 0 && GetKeyState(VK_MENU as i32) >= 0,
        VK_ESCAPE => cell.try_borrow().is_ok_and(|view| view.search.is_some()),
        _ => false,
    }
}

impl View {
    unsafe fn message(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_ERASEBKGND => return Some(1),
            WM_SIZE => self.resize(hwnd),
            WM_DPICHANGED_AFTERPARENT => {
                self.fonts = Fonts::new(hwnd, self.fonts.size);
                self.resize(hwnd);
                RedrawWindow(
                    hwnd,
                    std::ptr::null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ALLCHILDREN,
                );
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                self.paint(hwnd, dc);
                EndPaint(hwnd, &paint);
            }
            WM_PRINTCLIENT => self.paint(hwnd, wp as HDC),
            WM_TIMER => self.poll(hwnd),
            WM_GETDLGCODE => return Some(DLGC_WANTALLKEYS as isize),
            WM_SETFOCUS => {
                CreateCaret(hwnd, null_mut(), 1, self.fonts.height);
                invalidate(hwnd);
            }
            WM_KILLFOCUS => {
                DestroyCaret();
                self.high_surrogate = None;
                invalidate(hwnd);
            }
            WM_MOUSEMOVE if GetCapture() == hwnd => {
                self.mouse(hwnd, lp, false);
                invalidate(hwnd);
            }
            WM_CAPTURECHANGED => {
                self.drag = None;
                invalidate(hwnd);
            }
            WM_MOUSEWHEEL => self.wheel(hwnd, wp),
            WM_KEYDOWN => return Some(self.key(hwnd, wp as u16) as isize),
            WM_SYSKEYDOWN if lp & (1 << 29) != 0 && self.alt_navigation(hwnd, wp as u16) => {
                return Some(1);
            }
            // Let TranslateMessage apply the active layout and Shift. Windows
            // reserves Alt+Space for the window menu and sends AltGr as WM_CHAR.
            WM_CHAR | WM_SYSCHAR
                if msg == WM_CHAR || (lp & (1 << 29) != 0 && wp != VK_SPACE as usize) =>
            {
                self.character(hwnd, wp as u16, msg == WM_SYSCHAR);
            }
            WM_PASTE => self.paste(hwnd),
            WM_COPY => self.copy(hwnd),
            _ => return None,
        }
        Some(0)
    }
}
