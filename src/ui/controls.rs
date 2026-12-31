//! Child-window ownership, view switching and DPI-aware layout.
mod surface;
use super::{App, ids::*, rows::Row};
use crate::{drop_target, remote, terminal, win::*};
use std::{cell::Cell, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const SS_OWNERDRAW: u32 = 0x000D;
const REMOTE_BUTTONS: [(u16, &str, i32); 4] = [
    (GO, "转到", 62),
    (UP, "↑ 上级", 76),
    (REFRESH, "刷新", 70),
    (BACK, "返回连接", 106),
];

const PROFILE_BUTTONS: [(u16, &str, i32); 4] = [
    (ADD, "＋ 新建连接", 120),
    (EDIT, "编辑", 76),
    (DELETE, "删除", 76),
    (CONNECT, "连接", 92),
];

struct Button {
    id: u16,
    hwnd: HWND,
    width: i32,
    title: Cell<&'static str>,
}

unsafe fn toolbar(parent: HWND, specs: &[(u16, &'static str, i32)], visible: bool) -> Vec<Button> {
    specs
        .iter()
        .map(|&(id, title, width)| {
            let hwnd = button(parent, id, title);
            if !visible {
                ShowWindow(hwnd, SW_HIDE);
            }
            Button {
                id,
                hwnd,
                width,
                title: Cell::new(title),
            }
        })
        .collect()
}

unsafe fn headings(list: HWND, remote: bool) {
    let titles: &[&str] = if remote {
        &["名称", "大小", "修改时间"]
    } else {
        &["名称", "主机", "用户名"]
    };
    for (index, title) in titles.iter().enumerate() {
        column(list, index, title, scale(list, 100));
    }
}

pub(super) struct Controls {
    pub list: HWND,
    surface: Cell<RECT>,
    pub path: HWND,
    pub search: HWND,
    pub filter: HWND,
    pub close_filter: HWND,
    pub progress_bar: HWND,
    pub metrics: HWND,
    pub normal: HFONT,
    pub title: HFONT,
    pub registration: Option<drop_target::Registration>,
    buttons: Vec<Button>,
    remote_buttons: Vec<Button>,
    status: HWND,
    completion_visible: Cell<bool>,
}

impl Controls {
    pub(super) unsafe fn new(hwnd: HWND) -> Self {
        let list = list(hwnd, LIST);
        headings(list, false);
        ShowWindow(list, SW_SHOW);
        // Right aligned, vertically centered, literal text with end ellipsis.
        let status = child(hwnd, "STATIC", "就绪", WS_VISIBLE | 0x4282, 0, STATUS);
        SetWindowLongPtrW(status, GWLP_USERDATA, MUTED as isize);
        let filter = child(
            hwnd,
            "EDIT",
            "",
            WS_TABSTOP | ES_AUTOHSCROLL as u32,
            0,
            FILTER,
        );
        SendMessageW(
            filter,
            EM_SETCUEBANNER,
            1,
            wide("筛选当前目录").as_ptr() as isize,
        );
        let close_filter = child(
            hwnd,
            "BUTTON",
            "×",
            WS_TABSTOP | BS_OWNERDRAW as u32,
            0,
            CLOSE_FILTER,
        );
        let metrics = child(hwnd, "STATIC", "", SS_OWNERDRAW, 0, MONITOR);
        let search = child(
            hwnd,
            "EDIT",
            "",
            WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            WS_EX_CLIENTEDGE,
            SEARCH,
        );
        SendMessageW(
            search,
            EM_SETCUEBANNER,
            1,
            wide("搜索连接、分组或主机").as_ptr() as isize,
        );
        let buttons = toolbar(hwnd, &PROFILE_BUTTONS, true);
        let path = child(
            hwnd,
            "EDIT",
            "",
            WS_TABSTOP | ES_AUTOHSCROLL as u32,
            WS_EX_CLIENTEDGE,
            PATH,
        );
        let remote_buttons = toolbar(hwnd, &REMOTE_BUTTONS, false);
        let progress_bar = child(hwnd, "STATIC", "", SS_OWNERDRAW, 0, PROGRESS);
        // The parent also owns the blank margins around the scrolling rows.
        let registration = drop_target::Registration::register(hwnd, hwnd, super::drag::on_event);
        if let Err(e) = &registration {
            error(hwnd, &format!("无法注册文件拖放：{e}"));
        }
        Self {
            list,
            surface: Cell::default(),
            status,
            search,
            filter,
            close_filter,
            buttons,
            path,
            remote_buttons,
            metrics,
            registration: registration.ok(),
            progress_bar,
            normal: null_mut(),
            title: null_mut(),
            completion_visible: Cell::new(false),
        }
    }

    pub(super) unsafe fn fonts(&mut self, hwnd: HWND) {
        load_icons(self.list);
        let normal = font(hwnd, 16, FW_NORMAL as i32);
        for child in [
            self.list,
            self.status,
            self.search,
            self.filter,
            self.close_filter,
            self.path,
            self.metrics,
            GetDlgItem(hwnd, terminal::OPEN.into()),
        ] {
            set_font(child, normal);
        }
        for button in self.buttons.iter().chain(&self.remote_buttons) {
            set_font(button.hwnd, normal);
        }
        DeleteObject(self.normal);
        DeleteObject(self.title);
        self.normal = normal;
        self.title = font(hwnd, 30, FW_SEMIBOLD as i32);
    }

    pub(super) fn showing_completion(&self) -> bool {
        self.completion_visible.get()
    }

    pub(super) unsafe fn completed(&self, message: &str) {
        self.status(message, STATUS_TEXT_SUCCESS);
        self.completion_visible.set(true);
    }

    unsafe fn status(&self, message: &str, color: u32) {
        self.completion_visible.set(false);
        // WM_CTLCOLORSTATIC can run inside SetWindowText while App is borrowed.
        SetWindowLongPtrW(self.status, GWLP_USERDATA, color as isize);
        label(self.status, message);
        invalidate(self.status);
    }
}

impl Drop for Controls {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.normal);
            DeleteObject(self.title);
        }
    }
}

impl App {
    pub(super) unsafe fn status(&self, message: &str, color: u32) {
        self.controls.status(message, color);
    }

    pub(super) unsafe fn selection_changed(&self) {
        let idle = !self.activity.busy();
        let Some(dir) = &self.directory else {
            let selected = self.selected_profile_row();
            for (button, &(_, default, _)) in self.controls.buttons.iter().zip(&PROFILE_BUTTONS) {
                let title = match (selected, button.id) {
                    (Some(Row::Group(_)), EDIT) => "重命名",
                    (Some(Row::Group(_)), DELETE) => "解散",
                    (Some(Row::Group(i)), CONNECT) if self.groups.closed(i) => "展开",
                    (Some(Row::Group(_)), CONNECT) => "收起",
                    _ => default,
                };
                if button.title.replace(title) != title {
                    label(button.hwnd, title);
                    invalidate(button.hwnd);
                }
                EnableWindow(
                    button.hwnd,
                    i32::from(idle && (button.id == ADD || selected.is_some())),
                );
            }
            return;
        };
        let root = remote::parent(&dir.path, dir.platform) == dir.path;
        for button in &self.controls.remote_buttons {
            let enabled = match button.id {
                BACK => self.can_leave(),
                UP => idle && !root,
                _ => idle,
            };
            EnableWindow(button.hwnd, i32::from(enabled));
        }
    }

    pub(super) unsafe fn switch(&mut self, hwnd: HWND) {
        let remote_view = self.directory.is_some();
        let (profile_visibility, remote_visibility) = if remote_view {
            (SW_HIDE, SW_SHOW)
        } else {
            (SW_SHOW, SW_HIDE)
        };
        ShowWindow(self.controls.search, profile_visibility);
        for button in &self.controls.buttons {
            ShowWindow(button.hwnd, profile_visibility);
        }
        ShowWindow(self.controls.path, remote_visibility);
        ShowWindow(self.controls.metrics, remote_visibility);
        self.terminal.set_connected(hwnd, remote_view);
        if !remote_view {
            self.hide_filter();
            self.monitor = None;
        }
        for button in &self.controls.remote_buttons {
            ShowWindow(button.hwnd, remote_visibility);
        }
        SendMessageW(self.controls.list, LVM_DELETEALLITEMS, 0, 0);
        while SendMessageW(self.controls.list, LVM_DELETECOLUMN, 0, 0) != 0 {}
        headings(self.controls.list, remote_view);
        self.rows = Default::default();
        self.sort = Default::default();
        self.entered = std::time::Instant::now();
        self.layout(hwnd);
        if animations() {
            SetTimer(hwnd, TIMER, 15, None);
        }
        SetFocus(self.controls.list);
    }

    pub(super) unsafe fn layout(&self, hwnd: HWND) {
        let mut placements = Vec::with_capacity(12);
        let rect = self.terminal.layout(hwnd, self.filtering, &mut placements);
        let s = |n| scale(hwnd, n);
        let w = (rect.right - s(56)).max(1);
        let t = (self.entered.elapsed().as_secs_f32() / 0.16).min(1.0);
        let dy = if animations() {
            (s(9) as f32 * (1.0 - t).powi(3)) as i32
        } else {
            0
        };
        let mut right = rect.right - s(28);
        let remote = self.directory.is_some();
        let (field, buttons) = if remote {
            (self.controls.path, &self.controls.remote_buttons)
        } else {
            (self.controls.search, &self.controls.buttons)
        };
        for button in buttons.iter().rev() {
            right -= s(button.width);
            placements.push((button.hwnd, right, s(105), s(button.width), s(35)));
            right -= s(8);
        }
        placements.push((field, s(28), s(107), (right - s(28)).max(1), s(31)));
        let top = 151;
        let footer = if remote { 105 } else { 20 };
        self.controls.surface.set(RECT {
            left: s(28),
            top: s(top) + dy,
            right: rect.right - s(28),
            bottom: rect.bottom - s(footer),
        });
        let list = self.controls.list_placement();
        placements.push(list);
        placements.push((self.controls.progress_bar, s(28), s(95), w, s(4)));
        let status_left = if remote { s(206) } else { s(160) };
        placements.push((
            self.controls.status,
            status_left,
            s(66),
            (rect.right - s(28) - status_left).max(1),
            s(26),
        ));
        if remote {
            placements.push((self.controls.metrics, s(28), rect.bottom - s(97), w, s(79)));
            placements.push((
                self.controls.filter,
                rect.right - s(306),
                s(31),
                s(232),
                s(23),
            ));
            placements.push((
                self.controls.close_filter,
                rect.right - s(65),
                s(30),
                s(25),
                s(25),
            ));
        }
        place_controls(&placements);
        let w = list.3;
        let widths = if remote {
            let narrow = w < s(548);
            let time = s(if narrow { 155 } else { 176 });
            let size = s(if narrow { 82 } else { 96 });
            [w - time - size - s(19), size, time]
        } else {
            [w * 36 / 100, w * 39 / 100, w * 25 / 100 - s(19)]
        };
        for (index, width) in widths.into_iter().enumerate() {
            let width = width.max(75) as isize;
            if SendMessageW(self.controls.list, LVM_GETCOLUMNWIDTH, index, 0) != width {
                SendMessageW(self.controls.list, LVM_SETCOLUMNWIDTH, index, width);
            }
        }
        RedrawWindow(
            hwnd,
            std::ptr::null(),
            null_mut(),
            RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN,
        );
    }
}
