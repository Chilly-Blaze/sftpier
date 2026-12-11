#![allow(unsafe_op_in_unsafe_fn)]

use crate::win::*;
use std::{io, ptr::{null, null_mut}};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::*, WindowsAndMessaging::*},
};

const LIST: u16 = 100;
const STATUS: u16 = 101;
const TIMER: usize = 1;

struct App {
    list: HWND,
    status: HWND,
    normal: HFONT,
    title: HFONT,
    canvas: HBRUSH,
    entered: std::time::Instant,
}

impl App {
    unsafe fn new(hwnd: HWND) -> Self {
        let list = list(hwnd, LIST);
        column(list, 0, "名称", scale(hwnd, 260));
        column(list, 1, "主机", scale(hwnd, 345));
        ShowWindow(list, SW_SHOW);
        let status = child(hwnd, "STATIC", "就绪", WS_VISIBLE | 0x0200, 0, STATUS);
        let mut app = Self {
            list,
            status,
            normal: null_mut(),
            title: null_mut(),
            canvas: CreateSolidBrush(CANVAS),
            entered: std::time::Instant::now(),
        };
        app.fonts(hwnd);
        app
    }

    unsafe fn fonts(&mut self, hwnd: HWND) {
        let normal = font(hwnd, 16, FW_NORMAL as i32);
        set_font(self.list, normal);
        set_font(self.status, normal);
        DeleteObject(self.normal);
        DeleteObject(self.title);
        self.normal = normal;
        self.title = font(hwnd, 30, FW_SEMIBOLD as i32);
    }

    unsafe fn layout(&self, hwnd: HWND) {
        let mut rect = RECT::default();
        GetClientRect(hwnd, &mut rect);
        let s = |n| scale(hwnd, n);
        let w = (rect.right - s(56)).max(1);
        let t = (self.entered.elapsed().as_secs_f32() / 0.16).min(1.0);
        let dy = if animations() { (s(9) as f32 * (1.0-t).powi(3)) as i32 } else { 0 };
        MoveWindow(self.list, s(28), s(106) + dy, w, (rect.bottom - s(157)).max(1), 1);
        SendMessageW(self.list, LVM_SETCOLUMNWIDTH, 1, (w - s(266)).max(100) as isize);
        MoveWindow(self.status, s(28), rect.bottom - s(42), w, s(29), 1);
        invalidate(hwnd);
    }
}

impl Drop for App {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.normal);
            DeleteObject(self.title);
            DeleteObject(self.canvas);
        }
    }
}

unsafe extern "system" fn window(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let data = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if msg == WM_CREATE {
        configure(hwnd);
        let app = Box::new(App::new(hwnd));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(app) as isize);
        SetTimer(hwnd, TIMER, 15, None);
        return 0;
    }
    if let Some(app) = data.as_mut() {
        match msg {
            WM_SIZE => { app.layout(hwnd); return 0; }
            WM_DPICHANGED => {
                let suggested = &*(lp as *const RECT);
                app.fonts(hwnd);
                SetWindowPos(hwnd, null_mut(), suggested.left, suggested.top,
                    suggested.right-suggested.left, suggested.bottom-suggested.top, SWP_NOZORDER | SWP_NOACTIVATE);
                return 0;
            }
            WM_GETMINMAXINFO => {
                let limits = &mut *(lp as *mut MINMAXINFO);
                limits.ptMinTrackSize.x = scale(hwnd, 620);
                limits.ptMinTrackSize.y = scale(hwnd, 430);
                return 0;
            }
            WM_TIMER if wp == TIMER => {
                app.layout(hwnd);
                if app.entered.elapsed().as_millis() >= 160 { KillTimer(hwnd, TIMER); }
                return 0;
            }
            WM_ERASEBKGND => return 1,
            WM_CTLCOLORSTATIC => {
                let dc = wp as HDC;
                SetTextColor(dc, MUTED);
                SetBkColor(dc, CANVAS);
                return app.canvas as isize;
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                fill(dc, &paint.rcPaint, CANVAS);
                let s = |n| scale(hwnd, n);
                let mut title = RECT { left:s(28), top:s(22), right:s(580), bottom:s(67) };
                paint_text(dc, &mut title, "连接与已保存连接", app.title, INK, DT_SINGLELINE | DT_VCENTER);
                let mut subtitle = RECT { left:s(30), top:s(68), right:s(580), bottom:s(92) };
                paint_text(dc, &mut subtitle, "SSH / SFTP", app.normal, MUTED, DT_SINGLELINE | DT_VCENTER);
                EndPaint(hwnd, &paint);
                return 0;
            }
            WM_DESTROY => { PostQuitMessage(0); return 0; }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(data));
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

pub fn run() -> io::Result<()> {
    unsafe {
        let controls = INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES | ICC_STANDARD_CLASSES | ICC_PROGRESS_CLASS };
        InitCommonControlsEx(&controls);
        register("SftPier.Main", Some(window))?;
        let hwnd = CreateWindowExW(0, wide("SftPier.Main").as_ptr(), wide("轻栈 · SftPier").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, CW_USEDEFAULT, CW_USEDEFAULT, 960, 660,
            null_mut(), null_mut(), instance(), null());
        if hwnd.is_null() { return Err(io::Error::last_os_error()); }
        ShowWindow(hwnd, SW_SHOWNORMAL);
        let mut msg = MSG::default();
        loop {
            match GetMessageW(&mut msg, null_mut(), 0, 0) {
                -1 => return Err(io::Error::last_os_error()),
                0 => return Ok(()),
                _ => {
                    if IsDialogMessageW(hwnd, &msg) == 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
    }
}
