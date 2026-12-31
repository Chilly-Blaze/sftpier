//! One modal loop for every form. The stack-owned session outlives its HWND.
//! Reentrant paint reads only immutable GDI handles, never the borrowed page.
use super::layout::{ACCEPT, CANCEL, FIRST, Layout, Panel};
use crate::win::*;
use std::{cell::RefCell, io, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{
        Controls::{DRAWITEMSTRUCT, EM_SETSEL},
        Input::KeyboardAndMouse::*,
        WindowsAndMessaging::*,
    },
};

const CLASS: &str = "SftPier.Form";

pub(super) enum Decision {
    Stay,
    Close,
}

pub(super) trait Page {
    fn layout(&self) -> Layout;
    unsafe fn create(&self, panel: &Panel);
    unsafe fn command(&mut self, hwnd: HWND, wp: WPARAM) -> io::Result<Decision>;
    unsafe fn timer(&mut self, _hwnd: HWND, _id: usize) {}
    unsafe fn clear(&self, _hwnd: HWND) {}
}

struct Modal<'a> {
    page: RefCell<&'a mut dyn Page>,
    font: HFONT,
    brush: HBRUSH,
}

impl Drop for Modal<'_> {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.font);
            DeleteObject(self.brush);
        }
    }
}

pub(crate) unsafe fn register_form() -> io::Result<()> {
    register(CLASS, Some(dialog_proc))
}

pub(super) unsafe fn show(owner: HWND, title: &str, page: &mut dyn Page) {
    let layout = page.layout();
    let modal = Modal {
        page: RefCell::new(page),
        font: font(owner, 16, FW_NORMAL as i32),
        brush: CreateSolidBrush(CANVAS),
    };
    let width = scale(owner, layout.width());
    let height = scale(owner, layout.height());
    let mut bounds = RECT::default();
    GetWindowRect(owner, &mut bounds);
    let hwnd = CreateWindowExW(
        WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT,
        wide(CLASS).as_ptr(),
        wide(title).as_ptr(),
        WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
        (bounds.left + bounds.right - width) / 2,
        (bounds.top + bounds.bottom - height) / 2,
        width,
        height,
        owner,
        null_mut(),
        instance(),
        (&raw const modal).cast(),
    );
    if hwnd.is_null() {
        error(owner, &io::Error::last_os_error().to_string());
        return;
    }
    EnableWindow(owner, 0);
    ShowWindow(hwnd, SW_SHOW);
    let first = GetDlgItem(hwnd, FIRST.into());
    SetFocus(first);
    SendMessageW(first, EM_SETSEL, 0, -1);
    pump(hwnd);
    EnableWindow(owner, 1);
    if IsWindow(hwnd) != 0 {
        // Also clear sensitive fields if GetMessage failed or the app quit.
        modal.page.borrow().clear(hwnd);
        DestroyWindow(hwnd);
    }
    SetActiveWindow(owner);
}

unsafe fn pump(hwnd: HWND) {
    let mut message = MSG::default();
    while IsWindow(hwnd) != 0 {
        match GetMessageW(&mut message, null_mut(), 0, 0) {
            -1 => return,
            0 => {
                PostQuitMessage(message.wParam as i32);
                return;
            }
            _ => {}
        }
        if message.message == WM_KEYDOWN
            && (message.hwnd == hwnd || IsChild(hwnd, message.hwnd) != 0)
        {
            match message.wParam as u16 {
                VK_ESCAPE => {
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                    continue;
                }
                VK_RETURN if GetDlgCtrlID(message.hwnd) >= i32::from(FIRST) => {
                    PostMessageW(hwnd, WM_COMMAND, ACCEPT, 0);
                    continue;
                }
                _ => {}
            }
        }
        if IsDialogMessageW(hwnd, &message) == 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

unsafe extern "system" fn dialog_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let create = &*(lp as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
    }
    let data = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Modal<'_>;
    if let Some(modal) = data.as_ref() {
        match msg {
            WM_CREATE => {
                configure(hwnd);
                let page = modal.page.borrow();
                page.create(&Panel {
                    hwnd,
                    font: modal.font,
                    layout: page.layout(),
                });
                return 0;
            }
            WM_COMMAND => {
                let result = {
                    let Ok(mut page) = modal.page.try_borrow_mut() else {
                        return 0;
                    };
                    if wp & 0xffff == CANCEL {
                        Ok(Decision::Close)
                    } else {
                        page.command(hwnd, wp)
                    }
                };
                match result {
                    Ok(Decision::Close) => {
                        PostMessageW(hwnd, WM_CLOSE, 0, 0);
                    }
                    Ok(Decision::Stay) => {}
                    Err(e) => error(hwnd, &e.to_string()),
                }
                return 0;
            }
            WM_TIMER => {
                if let Ok(mut page) = modal.page.try_borrow_mut() {
                    page.timer(hwnd, wp);
                }
                return 0;
            }
            WM_CLOSE => {
                {
                    let Ok(page) = modal.page.try_borrow_mut() else {
                        return 0;
                    };
                    page.clear(hwnd);
                }
                DestroyWindow(hwnd);
                return 0;
            }
            WM_DRAWITEM if lp != 0 => {
                let item = &*(lp as *const DRAWITEMSTRUCT);
                draw_button(item, item.CtlID as usize == ACCEPT);
                return 1;
            }
            WM_ERASEBKGND => {
                let mut rect = RECT::default();
                GetClientRect(hwnd, &mut rect);
                FillRect(wp as HDC, &rect, modal.brush);
                return 1;
            }
            WM_CTLCOLORSTATIC => {
                let color = GetWindowLongPtrW(lp as HWND, GWLP_USERDATA) as u32;
                SetTextColor(wp as HDC, if color == 0 { MUTED } else { color });
                SetBkColor(wp as HDC, CANVAS);
                return modal.brush as isize;
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}
