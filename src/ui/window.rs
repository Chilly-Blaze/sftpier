//! Win32 ownership and message dispatch. Nested dialog loops may repaint
//! controls but cannot dispatch a second command or destroy a borrowed App.
use super::{App, Startup, drag, ids::*, paint, profiles};
use crate::{dialog, terminal, win::*};
use std::{cell::RefCell, io, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

unsafe extern "system" fn window(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_CREATE {
        configure(hwnd);
        let create = &mut *(lp as *mut CREATESTRUCTW);
        let startup = &mut *create.lpCreateParams.cast::<Option<Startup>>();
        state::attach(hwnd, App::new(hwnd, startup.take().unwrap()));
        SetTimer(hwnd, TIMER, 15, None);
        SetTimer(hwnd, POLL, 45, None);
        return 0;
    }
    if msg == WM_CTLCOLORSTATIC && GetDlgCtrlID(lp as HWND) == i32::from(STATUS) {
        return paint::status_brush(lp as HWND, wp as HDC);
    }
    if msg == WM_DRAWITEM && lp != 0 && paint::draw_item(&*(lp as *const DRAWITEMSTRUCT)) {
        return 1;
    }
    state::route(hwnd, msg, wp, lp, dispatch)
}

unsafe fn dispatch(
    cell: &RefCell<App>,
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> Option<LRESULT> {
    if msg == DRAG_OUT {
        drag::drag_out(hwnd, cell);
        return Some(0);
    }
    let Ok(mut app) = cell.try_borrow_mut() else {
        // DefWindowProc destroys the window on WM_CLOSE. A modal dialog may
        // still own a reference to App, so the outer loop must handle closing.
        return (msg == WM_CLOSE).then_some(0);
    };
    if app.reorder.is_some() && app.reorder_event(hwnd, msg, wp, lp) {
        return Some(0);
    }
    match msg {
        WM_SETCURSOR | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE | WM_CANCELMODE
        | WM_CAPTURECHANGED
            if app.terminal.mouse(hwnd, msg, wp, lp) =>
        {
            if msg == WM_SETCURSOR {
                return Some(1);
            }
            app.layout(hwnd);
            // Synchronous WM_PAINT and list custom draw need to borrow App.
            drop(app);
            RedrawWindow(
                hwnd,
                std::ptr::null(),
                null_mut(),
                RDW_UPDATENOW | RDW_ALLCHILDREN,
            );
            return Some(0);
        }

        WM_ACTIVATE
            if wp as u16 != WA_INACTIVE as u16
                && app.directory.is_none()
                && !app.activity.busy() =>
        {
            app.refresh_profiles();
            return None;
        }
        WM_COMMAND => {
            let id = wp as u16;
            let allowed = !app.drag.outgoing() || matches!(id, CANCEL_TRANSFER | FORCE_TRANSFER);
            let changed = !matches!(id, SEARCH | FILTER) || (wp >> 16) as u32 == EN_CHANGE;
            if allowed && changed {
                app.command(hwnd, id);
            }
        }
        WM_TIMER if wp == POLL => {
            app.poll(hwnd);
            app.tick_progress();
            let list = app.controls.list;
            app.rows.tick(list);
        }
        WM_CONTEXTMENU if wp as HWND == app.controls.list || wp as HWND == hwnd => {
            let point = POINT {
                x: lp as i16 as i32,
                y: (lp >> 16) as i16 as i32,
            };
            if wp as HWND == app.controls.list || PtInRect(&app.controls.list_bounds(), point) != 0
            {
                app.context_menu(hwnd, point);
            } else {
                return None;
            }
        }
        WM_NOTIFY if lp != 0 => return app.notify(hwnd, lp),
        WM_SIZE | WM_DPICHANGED | WM_GETMINMAXINFO => app.resize(hwnd, msg, wp, lp),
        WM_TIMER if wp == TIMER => {
            app.layout(hwnd);
            if app.entered.elapsed().as_millis() >= 160 {
                KillTimer(hwnd, TIMER);
            }
        }
        WM_ERASEBKGND => return Some(1),
        WM_PAINT => app.paint(hwnd),
        WM_DESTROY => {
            app.controls.registration.take();
            PostQuitMessage(0);
        }
        WM_CLOSE => {
            if app.should_close(hwnd) {
                drop(app);
                DestroyWindow(hwnd);
            }
        }
        _ => return None,
    }
    Some(0)
}

impl App {
    unsafe fn notify(&mut self, hwnd: HWND, lp: LPARAM) -> Option<LRESULT> {
        let notice = &*(lp as *const NMHDR);
        if notice.hwndFrom != self.controls.list {
            return None;
        }
        match notice.code {
            LVN_COLUMNCLICK => self.sort_by_column((*(lp as *const NMLISTVIEW)).iSubItem),
            NM_DBLCLK if (*(lp as *const NMITEMACTIVATE)).iItem >= 0 => {
                PostMessageW(hwnd, WM_COMMAND, CONNECT as usize, 0);
            }
            LVN_BEGINDRAG if self.directory.is_some() && !self.activity.busy() => {
                PostMessageW(hwnd, DRAG_OUT, 0, 0);
            }
            LVN_ITEMCHANGED => self.selection_changed(),
            LVN_KEYDOWN if (*(lp as *const NMLVKEYDOWN)).wVKey == VK_F2 => {
                let command = if self.directory.is_some() {
                    RENAME
                } else {
                    EDIT
                };
                PostMessageW(hwnd, WM_COMMAND, command as usize, 0);
            }
            NM_CUSTOMDRAW => return self.custom_draw(&mut *(lp as *mut NMLVCUSTOMDRAW)),
            _ => return None,
        }
        Some(0)
    }

    unsafe fn resize(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) {
        match msg {
            WM_SIZE => {
                if wp != SIZE_MINIMIZED as usize {
                    self.layout(hwnd);
                }
            }
            WM_DPICHANGED => {
                let suggested = &*(lp as *const RECT);
                self.controls.fonts(hwnd);
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                self.layout(hwnd);
            }
            WM_GETMINMAXINFO => {
                let limits = &mut *(lp as *mut MINMAXINFO);
                limits.ptMinTrackSize = self.terminal.minimum(hwnd);
            }

            _ => {}
        }
    }

    unsafe fn should_close(&mut self, hwnd: HWND) -> bool {
        if self.drag.outgoing() {
            self.drag.close();
            if let Some(stop) = self.activity.stop() {
                stop.force();
            } else {
                PostMessageW(hwnd, WM_CANCELMODE, 0, 0);
            }
            return false;
        }
        if let Some(stop) = self.activity.stop() {
            let message = if self.edit.is_some() {
                "关闭窗口会中止传输和编辑回传。本地编辑副本会保留，远端可能留下部分传输文件。是否关闭？"
            } else {
                "关闭窗口会中止传输，远端可能留下部分传输文件。是否关闭？"
            };
            if !confirm(hwnd, "关闭轻栈", message, MB_ICONWARNING) {
                return false;
            }
            stop.force();
            return true;
        }
        if self.edit.is_some() {
            self.end_edit(hwnd);
            return false;
        }
        !self.activity.busy() || self.directory.is_none()
    }
}

unsafe fn shortcut(hwnd: HWND, msg: &MSG) -> bool {
    if msg.message != WM_KEYDOWN {
        return false;
    }
    match msg.wParam as u16 {
        key if key == u16::from(b'F') && GetKeyState(VK_CONTROL as i32) < 0 => {
            SendMessageW(hwnd, WM_COMMAND, FIND as usize, 0);
        }
        VK_ESCAPE if IsWindowVisible(GetDlgItem(hwnd, FILTER as i32)) != 0 => {
            SendMessageW(hwnd, WM_COMMAND, CLOSE_FILTER as usize, 0);
        }
        VK_RETURN => match GetDlgCtrlID(msg.hwnd) as u16 {
            FILTER => {
                let list = GetDlgItem(hwnd, LIST as i32);
                if SendMessageW(list, LVM_GETITEMCOUNT, 0, 0) > 0 {
                    SetFocus(list);
                    select(list, 0);
                }
            }
            PATH => {
                PostMessageW(hwnd, WM_COMMAND, GO as usize, 0);
            }
            LIST => {
                PostMessageW(hwnd, WM_COMMAND, CONNECT as usize, 0);
            }
            _ => return false,
        },
        _ => return false,
    }
    true
}

pub fn run() -> io::Result<()> {
    unsafe {
        let _ole = Ole::init()?;
        let controls = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES | ICC_STANDARD_CLASSES | ICC_PROGRESS_CLASS,
        };
        InitCommonControlsEx(&controls);
        register("SftPier.Main", Some(window))?;
        terminal::register_window()?;
        dialog::register_form()?;
        let mut startup = Some(Startup::open()?);
        let hwnd = CreateWindowExW(
            0,
            wide("SftPier.Main").as_ptr(),
            wide("轻栈 · SftPier").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            960,
            660,
            null_mut(),
            null_mut(),
            instance(),
            (&mut startup as *mut Option<Startup>).cast(),
        );
        if hwnd.is_null() {
            return Err(io::Error::last_os_error());
        }
        ShowWindow(hwnd, SW_SHOWNORMAL);
        let mut msg = MSG::default();
        loop {
            match GetMessageW(&mut msg, null_mut(), 0, 0) {
                -1 => return Err(io::Error::last_os_error()),
                0 => return Ok(()),
                _ => {}
            }
            if profiles::profile_input(hwnd, &msg)
                || terminal::dispatch(hwnd, &msg)
                || shortcut(hwnd, &msg)
            {
                continue;
            }
            if IsDialogMessageW(hwnd, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
