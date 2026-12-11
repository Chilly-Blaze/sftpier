#![allow(unsafe_op_in_unsafe_fn)]

use crate::{config::Profiles, dialog, win::*};
use std::cell::RefCell;
use std::{io, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const LIST: u16 = 100;
const STATUS: u16 = 101;
const TIMER: usize = 1;
const SEARCH: u16 = 102;
const ADD: u16 = 103;
const EDIT: u16 = 104;
const DELETE: u16 = 105;
const CONNECT: u16 = 106;
const PROFILE_BUTTONS: [(u16, &str, i32); 4] =
    [(ADD, "＋ 新建连接", 120), (EDIT, "编辑", 76), (DELETE, "删除", 76), (CONNECT, "连接", 92)];

struct App {
    list: HWND,
    status: HWND,
    search: HWND,
    buttons: Vec<(HWND, i32)>,
    profiles: Profiles,
    filtered: Vec<usize>,
    normal: HFONT,
    title: HFONT,
    canvas: HBRUSH,
    entered: std::time::Instant,
}

impl App {
    unsafe fn new(hwnd: HWND, profiles: Profiles) -> Self {
        let list = list(hwnd, LIST);
        column(list, 0, "名称", scale(hwnd, 240));
        column(list, 1, "主机", scale(hwnd, 280));
        column(list, 2, "用户名", scale(hwnd, 140));
        ShowWindow(list, SW_SHOW);
        let status = child(hwnd, "STATIC", "就绪", WS_VISIBLE | 0x0200, 0, STATUS);
        let search = child(hwnd, "EDIT", "", WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            WS_EX_CLIENTEDGE, SEARCH);
        SendMessageW(search, EM_SETCUEBANNER, 1, wide("搜索名称、主机或用户名").as_ptr() as isize);
        let buttons = PROFILE_BUTTONS.iter().map(|(id, title, width)| (button(hwnd, *id, title), *width)).collect();
        let mut app = Self {
            list,
            status,
            search,
            buttons,
            profiles,
            filtered: Vec::new(),
            normal: null_mut(),
            title: null_mut(),
            canvas: CreateSolidBrush(CANVAS),
            entered: std::time::Instant::now(),
        };
        app.fonts(hwnd);
        app.populate();
        app
    }

    unsafe fn fonts(&mut self, hwnd: HWND) {
        let normal = font(hwnd, 16, FW_NORMAL as i32);
        set_font(self.list, normal);
        set_font(self.status, normal);
        set_font(self.search, normal);
        for &(hwnd, _) in &self.buttons { set_font(hwnd, normal); }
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
        let mut right = rect.right - s(28);
        for &(button, width) in self.buttons.iter().rev() {
            right -= s(width);
            MoveWindow(button, right, s(105), s(width), s(35), 1);
            right -= s(8);
        }
        MoveWindow(self.search, s(28), s(107), (right-s(28)).max(1), s(31), 1);
        MoveWindow(self.list, s(28), s(151) + dy, w, (rect.bottom - s(202)).max(1), 1);
        SendMessageW(self.list, LVM_SETCOLUMNWIDTH, 0, (w * 36 / 100) as isize);
        SendMessageW(self.list, LVM_SETCOLUMNWIDTH, 1, (w * 39 / 100) as isize);
        SendMessageW(self.list, LVM_SETCOLUMNWIDTH, 2, (w * 25 / 100 - s(4)) as isize);
        MoveWindow(self.status, s(28), rect.bottom - s(42), w, s(29), 1);
        invalidate(hwnd);
    }

    unsafe fn profile_index(&self) -> Option<usize> {
        selected(self.list).first().and_then(|i| self.filtered.get(*i)).copied()
    }

    unsafe fn populate(&mut self) {
        let filter = text(self.search).trim().to_lowercase();
        let previous = self.profile_index();
        self.filtered.clear();
        SendMessageW(self.list, WM_SETREDRAW, 0, 0);
        SendMessageW(self.list, LVM_DELETEALLITEMS, 0, 0);
        for (index, profile) in self.profiles.items().iter().enumerate() {
            if [&profile.name, &profile.host, &profile.user].iter().any(|field| field.to_lowercase().contains(&filter)) {
                row(self.list, self.filtered.len(), &[&profile.name, &format!("{}:{}", profile.host, profile.port), &profile.user]);
                self.filtered.push(index);
            }
        }
        if let Some(i) = self.filtered.iter().position(|i| Some(*i) == previous) { select(self.list, i); }
        SendMessageW(self.list, WM_SETREDRAW, 1, 0);
        invalidate(self.list);
        self.selection_changed();
        label(self.status, if self.profiles.items().is_empty() { "新建连接以访问远程文件。" } else { "双击连接即可打开。" });
    }

    unsafe fn selection_changed(&self) {
        let enabled = self.profile_index().is_some();
        for &(button, _) in &self.buttons[1..] { EnableWindow(button, i32::from(enabled)); }
    }

    unsafe fn command(&mut self, hwnd: HWND, id: u16) {
        let index = self.profile_index();
        let result = match id {
            ADD | EDIT => {
                if id == EDIT && index.is_none() { return; }
                let index = if id == EDIT { index } else { None };
                let Some(profile) = dialog::profile(hwnd, index.map(|i| &self.profiles.items()[i])) else { return; };
                self.profiles.change(index, Some(profile))
            }
            DELETE => {
                let Some(index) = index else { return; };
                let name = &self.profiles.items()[index].name;
                if MessageBoxW(hwnd, wide(&format!("删除连接 “{name}”？")).as_ptr(),
                    wide("删除连接").as_ptr(), MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2) != IDYES {
                    return;
                }
                self.profiles.change(Some(index), None)
            }
            CONNECT => {
                label(self.status, "连接配置已就绪。");
                return;
            }
            SEARCH => { self.populate(); return; }
            _ => return,
        };
        match result {
            Ok(()) => { self.populate(); label(self.status, "连接列表已保存。"); }
            Err(e) => error(hwnd, &e.to_string()),
        }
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
    let data = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RefCell<App>;
    if msg == WM_CREATE {
        configure(hwnd);
        let create = &mut *(lp as *mut CREATESTRUCTW);
        let profiles = &mut *create.lpCreateParams.cast::<Option<Profiles>>();
        let app = Box::new(RefCell::new(App::new(hwnd, profiles.take().unwrap())));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(app) as isize);
        SetTimer(hwnd, TIMER, 15, None);
        return 0;
    }
    if !data.is_null() && msg == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(Box::from_raw(data));
    } else if let Some(cell) = data.as_ref() && let Ok(mut app) = cell.try_borrow_mut() {
        match msg {
            WM_COMMAND => { app.command(hwnd, wp as u16); return 0; }
            WM_DRAWITEM => {
                let item = &*(lp as *const DRAWITEMSTRUCT);
                if item.CtlType == ODT_BUTTON { draw_button(item, item.CtlID == ADD as u32 || item.CtlID == CONNECT as u32); return 1; }
            }
            WM_NOTIFY => {
                let notice = &*(lp as *const NMHDR);
                if notice.hwndFrom == app.list {
                    match notice.code {
                        NM_DBLCLK => { app.command(hwnd, CONNECT); return 0; }
                        LVN_ITEMCHANGED => { app.selection_changed(); return 0; }
                        LVN_KEYDOWN => {
                            if (*(lp as *const NMLVKEYDOWN)).wVKey == VK_F2 { app.command(hwnd, EDIT); return 0; }
                        }
                        NM_CUSTOMDRAW => {
                            let draw = &mut *(lp as *mut NMLVCUSTOMDRAW);
                            match draw.nmcd.dwDrawStage {
                                CDDS_PREPAINT => return CDRF_NOTIFYITEMDRAW as isize,
                                CDDS_ITEMPREPAINT => {
                                    draw.clrText = INK;
                                    draw.clrTextBk = if draw.nmcd.dwItemSpec % 2 == 0 { PANEL } else { CANVAS };
                                    return CDRF_NEWFONT as isize;
                                }
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
            }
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
        dialog::register_form()?;
        let mut profiles = Some(Profiles::open()?);
        let hwnd = CreateWindowExW(0, wide("SftPier.Main").as_ptr(), wide("轻栈 · SftPier").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, CW_USEDEFAULT, CW_USEDEFAULT, 960, 660,
            null_mut(), null_mut(), instance(), (&mut profiles as *mut Option<Profiles>).cast());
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
