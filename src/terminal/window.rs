//! All terminal child-window creation, focus and message routing.
use super::{Fonts, MK_CONTROL, Search, View, draw_button, toolbar::*};
use crate::{
    config::Profile,
    win::{child, invalidate, register, scale, text},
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
    let view = Box::new(RefCell::new(View::new(window, profile, base)));
    SetWindowLongPtrW(window, GWLP_USERDATA, Box::into_raw(view) as isize);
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
    let data = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RefCell<View>;
    if !data.is_null() && msg == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(Box::from_raw(data));
    } else if let Some(cell) = data.as_ref()
        && let Ok(mut view) = cell.try_borrow_mut()
    {
        match msg {
            WM_KEYDOWN
                if (wp == VK_F as usize
                    && GetKeyState(VK_CONTROL as i32) < 0
                    && GetKeyState(VK_MENU as i32) >= 0)
                    || (wp == VK_ESCAPE as usize && view.search.is_some()) =>
            {
                drop(view);
                let command = if wp == VK_ESCAPE as usize {
                    CLOSE
                } else {
                    FIND
                };
                SendMessageW(hwnd, WM_COMMAND, command.into(), 0);
                return 1;
            }
            WM_COMMAND => {
                let focus = view.command(hwnd, wp, lp);
                drop(view);
                // SetFocus sends synchronous focus messages back to this window.
                if let Some(control) = focus {
                    SetFocus(control);
                    if wp as u16 == FIND {
                        SendMessageW(control, EM_SETSEL, 0, -1);
                    }
                }
                return 0;
            }
            WM_ERASEBKGND => return 1,
            WM_SIZE => {
                view.resize(hwnd);
                return 0;
            }
            WM_DPICHANGED_AFTERPARENT => {
                view.fonts = Fonts::new(hwnd, view.fonts.size);
                view.resize(hwnd);
                RedrawWindow(
                    hwnd,
                    std::ptr::null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ALLCHILDREN,
                );
                return 0;
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                view.paint(hwnd, dc);
                EndPaint(hwnd, &paint);
                return 0;
            }
            WM_PRINTCLIENT => {
                view.paint(hwnd, wp as HDC);
                return 0;
            }
            WM_TIMER => {
                view.poll(hwnd);
                return 0;
            }
            WM_GETDLGCODE => return DLGC_WANTALLKEYS as isize,
            WM_SETFOCUS => {
                CreateCaret(hwnd, null_mut(), 1, view.fonts.height);
                invalidate(hwnd);
                return 0;
            }
            WM_KILLFOCUS => {
                DestroyCaret();
                view.high_surrogate = None;
                invalidate(hwnd);
                return 0;
            }
            WM_LBUTTONDOWN => {
                drop(view);
                SetFocus(hwnd);
                SetCapture(hwnd);
                let mut view = cell.borrow_mut();
                view.mouse(hwnd, lp, true);
                invalidate(hwnd);
                return 0;
            }
            WM_MOUSEMOVE if GetCapture() == hwnd => {
                view.mouse(hwnd, lp, false);
                invalidate(hwnd);
                return 0;
            }
            WM_LBUTTONUP if GetCapture() == hwnd => {
                drop(view);
                ReleaseCapture();
                return 0;
            }
            WM_CAPTURECHANGED => {
                view.drag = None;
                invalidate(hwnd);
                return 0;
            }
            WM_RBUTTONDOWN if (lp >> 16) as i16 as i32 >= scale(hwnd, 37) => {
                drop(view);
                SetFocus(hwnd);
                let mut view = cell.borrow_mut();
                if view.selected().is_some() {
                    view.copy(hwnd);
                } else {
                    view.paste(hwnd);
                }
                return 0;
            }
            WM_MOUSEWHEEL => {
                view.wheel(hwnd, wp);
                return 0;
            }
            WM_KEYDOWN => return view.key(hwnd, wp as u16) as isize,
            WM_SYSKEYDOWN if lp & (1 << 29) != 0 && view.alt_navigation(hwnd, wp as u16) => {
                return 1;
            }
            // Let TranslateMessage apply the active layout and Shift. Windows
            // reserves Alt+Space for the window menu and sends AltGr as WM_CHAR.
            WM_CHAR | WM_SYSCHAR
                if msg == WM_CHAR || (lp & (1 << 29) != 0 && wp != VK_SPACE as usize) =>
            {
                view.character(hwnd, wp as u16, msg == WM_SYSCHAR);
                return 0;
            }
            WM_PASTE => {
                view.paste(hwnd);
                return 0;
            }
            WM_COPY => {
                view.copy(hwnd);
                return 0;
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}
