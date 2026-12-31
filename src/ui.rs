#![allow(unsafe_op_in_unsafe_fn)]

use crate::{
    config::{Platform, Profile, Profiles},
    dialog,
    monitor::{Monitor, Usage},
    remote::{self, Command, Directory, Event, Mutation, Worker},
    terminal,
    win::*,
};
use crate::{
    drop_target,
    transfer::{Progress, Stop, Transfer},
};
use std::cell::RefCell;
use std::{io, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

pub(crate) const LIST: u16 = 100;
const STATUS: u16 = 101;
const TIMER: usize = 1;
const SEARCH: u16 = 102;
const ADD: u16 = 103;
const EDIT: u16 = 104;
const DELETE: u16 = 105;
const CONNECT: u16 = 106;
const PATH: u16 = 110;
const UP: u16 = 111;
const REFRESH: u16 = 112;
const BACK: u16 = 113;
const GO: u16 = 114;
const POLL: usize = 2;
const CREATE_FILE: u16 = 115;
const RENAME: u16 = 116;
const COPY: u16 = 117;
const UPLOAD: u16 = 118;
const DOWNLOAD: u16 = 119;
const CANCEL_TRANSFER: u16 = 120;
const OPEN: u16 = 121;
const END_EDIT: u16 = 122;
const REMOVE: u16 = 123;
const OPEN_FOLDER: u16 = 124;
const FORCE_TRANSFER: u16 = 125;
const TRANSFER_DETAIL: u16 = 126;
const MONITOR: u16 = 130;
const FIND: u16 = 131;
const FILTER: u16 = 132;
const CLOSE_FILTER: u16 = 133;
const PROGRESS: u16 = 134;
const SS_OWNERDRAW: u32 = 0x000D;
const DRAG_OUT: u32 = WM_APP + 4;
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

struct App {
    list: HWND,
    status: HWND,
    search: HWND,
    filter: HWND,
    close_filter: HWND,
    filtering: bool,
    buttons: Vec<(HWND, i32)>,
    profiles: Profiles,
    filtered: Vec<usize>,
    path: HWND,
    remote_buttons: Vec<(HWND, i32)>,
    terminal: terminal::Dock,
    directory: Option<Directory>,
    monitor: Option<Monitor>,
    metrics: HWND,
    pulse: Option<(usize, std::time::Instant)>,
    session: Option<Worker>,
    session_name: String,
    busy: bool,
    registration: Option<drop_target::Registration>,
    progress: Option<Progress>,
    transfer_detail: Option<String>,
    close_after_drag: bool,
    progress_bar: HWND,
    stop: Option<Stop>,
    shown_progress: u32,
    completed: Option<std::time::Instant>,
    drag: Option<Option<usize>>,
    dragging_out: bool,
    hovered: Option<usize>,
    hover_started: std::time::Instant,
    editing: bool,
    edit_status: String,
    edit_failed: bool,
    normal: HFONT,
    title: HFONT,
    entered: std::time::Instant,
}

impl App {
    unsafe fn new(hwnd: HWND, profiles: Profiles) -> Self {
        let list = list(hwnd, LIST);
        column(list, 0, "名称", scale(hwnd, 240));
        column(list, 1, "主机", scale(hwnd, 280));
        column(list, 2, "用户名", scale(hwnd, 140));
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
            wide("搜索名称、主机或用户名").as_ptr() as isize,
        );
        let buttons = PROFILE_BUTTONS
            .iter()
            .map(|(id, title, width)| (button(hwnd, *id, title), *width))
            .collect();
        let path = child(
            hwnd,
            "EDIT",
            "",
            WS_TABSTOP | ES_AUTOHSCROLL as u32,
            WS_EX_CLIENTEDGE,
            PATH,
        );
        let remote_buttons = REMOTE_BUTTONS
            .iter()
            .map(|(id, title, width)| {
                let control = button(hwnd, *id, title);
                ShowWindow(control, SW_HIDE);
                (control, *width)
            })
            .collect();
        let progress_bar = child(hwnd, "STATIC", "", SS_OWNERDRAW, 0, PROGRESS);
        let registration = drop_target::Registration::register(list, hwnd);
        if let Err(e) = &registration {
            error(hwnd, &format!("无法注册文件拖放：{e}"));
        }
        let mut app = Self {
            list,
            status,
            search,
            filter,
            close_filter,
            filtering: false,
            buttons,
            profiles,
            filtered: Vec::new(),
            path,
            remote_buttons,
            terminal: terminal::Dock::new(hwnd),
            directory: None,
            monitor: None,
            metrics,
            pulse: None,
            session: None,
            session_name: String::new(),
            busy: false,
            registration: registration.ok(),
            progress: None,
            progress_bar,
            stop: None,
            shown_progress: 0,
            completed: None,
            drag: None,
            dragging_out: false,
            close_after_drag: false,
            transfer_detail: None,
            hovered: None,
            hover_started: std::time::Instant::now(),
            editing: false,
            edit_status: String::new(),
            edit_failed: false,
            normal: null_mut(),
            title: null_mut(),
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
        set_font(self.filter, normal);
        set_font(self.close_filter, normal);
        set_font(self.path, normal);
        set_font(self.metrics, normal);
        set_font(GetDlgItem(hwnd, terminal::OPEN.into()), normal);
        for &(hwnd, _) in self.buttons.iter().chain(&self.remote_buttons) {
            set_font(hwnd, normal);
        }
        DeleteObject(self.normal);
        DeleteObject(self.title);
        self.normal = normal;
        self.title = font(hwnd, 30, FW_SEMIBOLD as i32);
    }

    unsafe fn layout(&self, hwnd: HWND) {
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
            (self.path, &self.remote_buttons)
        } else {
            (self.search, &self.buttons)
        };
        for &(button, width) in buttons.iter().rev() {
            right -= s(width);
            placements.push((button, right, s(105), s(width), s(35)));
            right -= s(8);
        }
        placements.push((field, s(28), s(107), (right - s(28)).max(1), s(31)));
        let top = 151;
        let footer = if remote { 105 } else { 20 };
        let list_height = (rect.bottom - s(top + footer) - dy).max(1);
        placements.push((self.list, s(28), s(top) + dy, w, list_height));
        placements.push((self.progress_bar, s(28), s(95), w, s(4)));
        let status_left = if remote { s(206) } else { s(160) };
        placements.push((
            self.status,
            status_left,
            s(66),
            (rect.right - s(28) - status_left).max(1),
            s(26),
        ));
        if remote {
            placements.push((self.metrics, s(28), rect.bottom - s(97), w, s(79)));
            placements.push((self.filter, rect.right - s(306), s(31), s(232), s(23)));
            placements.push((self.close_filter, rect.right - s(65), s(30), s(25), s(25)));
        }
        place_controls(&placements);
        let widths = if remote {
            let narrow = w < s(548);
            let time = s(if narrow { 155 } else { 176 });
            let size = s(if narrow { 82 } else { 96 });
            let kind = s(if narrow { 65 } else { 83 });
            vec![w - time - size - kind - s(19), size, kind, time]
        } else {
            vec![w * 36 / 100, w * 39 / 100, w * 25 / 100 - s(19)]
        };
        for (index, width) in widths.into_iter().enumerate() {
            let width = width.max(75) as isize;
            if SendMessageW(self.list, LVM_GETCOLUMNWIDTH, index, 0) != width {
                SendMessageW(self.list, LVM_SETCOLUMNWIDTH, index, width);
            }
        }
        RedrawWindow(
            hwnd,
            std::ptr::null(),
            null_mut(),
            RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN,
        );
    }

    unsafe fn set_status_color(&self, color: u32) {
        SetWindowLongPtrW(self.status, GWLP_USERDATA, color as isize);
    }

    unsafe fn status_color(&self) -> u32 {
        GetWindowLongPtrW(self.status, GWLP_USERDATA) as u32
    }

    unsafe fn status(&self, message: &str, color: u32) {
        self.set_status_color(color);
        label(self.status, message);
        invalidate(self.status);
    }

    unsafe fn hover(&mut self) {
        let mut point = POINT::default();
        GetCursorPos(&mut point);
        let row = if WindowFromPoint(point) == self.list {
            self.hit_row(point)
        } else {
            None
        };
        if row != self.hovered {
            self.hovered = row;
            self.hover_started = std::time::Instant::now();
            invalidate(self.list);
        } else if row.is_some() && self.hover_started.elapsed().as_millis() < 180 {
            invalidate(self.list);
        }
    }

    unsafe fn profile_index(&self) -> Option<usize> {
        selected(self.list)
            .first()
            .and_then(|i| self.filtered.get(*i))
            .copied()
    }

    unsafe fn populate(&mut self) {
        let filter = text(self.search).trim().to_lowercase();
        let previous = self.profile_index();
        self.set_status_color(MUTED);
        self.filtered.clear();
        SendMessageW(self.list, WM_SETREDRAW, 0, 0);
        SendMessageW(self.list, LVM_DELETEALLITEMS, 0, 0);
        for (index, profile) in self.profiles.items().iter().enumerate() {
            if [&profile.name, &profile.target.host, &profile.target.user]
                .iter()
                .any(|field| field.to_lowercase().contains(&filter))
            {
                row(
                    self.list,
                    self.filtered.len(),
                    &[
                        &profile.name,
                        &format!("{}:{}", profile.target.host, profile.target.port),
                        &profile.target.user,
                    ],
                );
                self.filtered.push(index);
            }
        }
        if let Some(i) = self.filtered.iter().position(|i| Some(*i) == previous) {
            select(self.list, i);
        }
        SendMessageW(self.list, WM_SETREDRAW, 1, 0);
        invalidate(self.list);
        self.selection_changed();
        label(
            self.status,
            if self.busy {
                "正在连接…"
            } else if self.profiles.items().is_empty() {
                "新建连接以访问远程文件。"
            } else {
                "双击连接即可打开。"
            },
        );
    }

    unsafe fn refresh_profiles(&mut self) -> bool {
        match self.profiles.refresh() {
            Ok(true) => {
                self.filtered.clear();
                self.populate();
                self.status("连接列表已更新，请重新选择。", MUTED);
            }
            Err(e) => self.status(&e.to_string(), FAILURE),
            Ok(false) => return false,
        }
        true
    }

    unsafe fn selection_changed(&self) {
        let enabled = self.profile_index().is_some() && !self.busy;
        EnableWindow(self.buttons[0].0, i32::from(!self.busy));
        for &(button, _) in &self.buttons[1..] {
            EnableWindow(button, i32::from(enabled));
        }
        for (index, &(button, _)) in self.remote_buttons.iter().enumerate() {
            let root = self
                .directory
                .as_ref()
                .is_some_and(|dir| remote::parent(&dir.path, dir.platform) == dir.path);
            EnableWindow(
                button,
                i32::from(if index == 3 {
                    self.stop.is_none() && !self.editing && !self.busy
                } else {
                    !self.busy && !(index == 1 && root)
                }),
            );
        }
    }

    unsafe fn start_connection(&mut self, profile: Profile) {
        self.set_status_color(MUTED);
        self.session_name = profile.name.clone();
        self.session = Some(Worker::connect(profile, self.profiles.base.clone()));
        self.busy = true;
        self.selection_changed();
        label(self.status, &format!("正在连接 {}…", self.session_name));
    }

    unsafe fn switch(&mut self, hwnd: HWND, remote_view: bool) {
        let (profile_visibility, remote_visibility) = if remote_view {
            (SW_HIDE, SW_SHOW)
        } else {
            (SW_SHOW, SW_HIDE)
        };
        ShowWindow(self.search, profile_visibility);
        for &(button, _) in &self.buttons {
            ShowWindow(button, profile_visibility);
        }
        ShowWindow(self.path, remote_visibility);
        ShowWindow(self.metrics, remote_visibility);
        self.terminal.set_connected(hwnd, remote_view);
        if !remote_view {
            self.hide_filter();
            self.monitor = None;
        }
        for &(button, _) in &self.remote_buttons {
            ShowWindow(button, remote_visibility);
        }
        SendMessageW(self.list, LVM_DELETEALLITEMS, 0, 0);
        while SendMessageW(self.list, LVM_DELETECOLUMN, 0, 0) != 0 {}
        let headings: &[&str] = if remote_view {
            &["名称", "大小", "类型", "修改时间"]
        } else {
            &["名称", "主机", "用户名"]
        };
        for (index, title) in headings.iter().enumerate() {
            column(self.list, index, title, scale(hwnd, 100));
        }
        self.hovered = None;
        self.entered = std::time::Instant::now();
        self.layout(hwnd);
        if animations() {
            SetTimer(hwnd, TIMER, 15, None);
        }
        SetFocus(self.list);
    }

    unsafe fn render_metrics(&self, update: Option<Option<crate::monitor::Sample>>) {
        let Some(dir) = &self.directory else { return };
        let (platform, disk) = match dir.platform {
            Platform::Linux => ("Linux", "根分区"),
            Platform::Windows => ("Windows", "系统盘"),
        };
        let state = match &update {
            None => "正在采集…",
            Some(None) => "监控数据不可用 · 将自动重试",
            Some(Some(_)) => "每 5 秒采样",
        };
        let sample = update.flatten().unwrap_or_default();
        let cpu = sample
            .cpu
            .map_or_else(|| "—".into(), |cpu| format!("{cpu}%"));
        let (memory, memory_usage) = usage("内存", sample.memory);
        let (disk, disk_usage) = usage(disk, sample.disk);
        let uptime = sample.uptime.map_or_else(
            || "—".into(),
            |seconds| {
                let hours = seconds / 3600;
                if hours >= 24 {
                    format!("{}天 {}小时", hours / 24, hours % 24)
                } else {
                    format!("{hours}小时 {}分", seconds / 60 % 60)
                }
            },
        );
        let summary = format!(
            "主机监控 · {platform}  |  {state}\nCPU\n{cpu}\n{memory}\n{memory_usage}\n{disk}\n{disk_usage}\n运行时间\n{uptime}"
        );
        if text(self.metrics) != summary {
            label(self.metrics, &summary);
            invalidate(self.metrics);
        }
    }

    fn entry(&self, row: usize) -> Option<&remote::Entry> {
        self.directory
            .as_ref()?
            .entries
            .get(*self.filtered.get(row)?)
    }

    unsafe fn hide_filter(&mut self) {
        self.filtering = false;
        label(self.filter, "");
        ShowWindow(self.filter, SW_HIDE);
        ShowWindow(self.close_filter, SW_HIDE);
    }

    unsafe fn render_directory(&mut self) {
        let Some(dir) = &self.directory else {
            return;
        };
        let filter = text(self.filter).trim().to_lowercase();
        self.filtered.clear();
        self.pulse = None;
        self.hovered = None;
        label(self.path, &dir.path);
        SendMessageW(self.list, WM_SETREDRAW, 0, 0);
        SendMessageW(self.list, LVM_DELETEALLITEMS, 0, 0);
        for (index, entry) in dir.entries.iter().enumerate() {
            if !filter.is_empty() && !entry.name.to_lowercase().contains(&filter) {
                continue;
            }
            self.filtered.push(index);
            let kind = if entry.dir() {
                "文件夹"
            } else if entry.file() {
                "文件"
            } else {
                "链接 / 特殊"
            };
            let size = if entry.file() {
                entry.stat.size.map(bytes).unwrap_or("—".into())
            } else {
                "—".into()
            };
            let modified = entry.stat.mtime.map(time_label).unwrap_or("—".into());
            row(
                self.list,
                self.filtered.len() - 1,
                &[&entry.name, &size, kind, &modified],
            );
        }
        SendMessageW(self.list, WM_SETREDRAW, 1, 0);
        invalidate(self.list);
        self.directory_status();
        self.selection_changed();
    }

    unsafe fn directory_status(&mut self) {
        let Some(dir) = &self.directory else { return };
        self.set_status_color(if self.edit_failed { FAILURE } else { MUTED });
        let skipped = if dir.skipped == 0 {
            String::new()
        } else {
            format!(" · {} 个名称无法显示", dir.skipped)
        };
        if self.stop.is_some() {
            self.update_progress();
        } else if !self.terminal.is_connected() {
            self.status("SSH 连接中断，刷新后重连。", FAILURE);
        } else if self.filtering {
            label(
                self.status,
                &format!(
                    "匹配 {} / {} 项{skipped}",
                    self.filtered.len(),
                    dir.entries.len()
                ),
            );
        } else if self.editing {
            label(self.status, &self.edit_status);
        } else {
            label(
                self.status,
                &format!(
                    "已连接 · {} 个项目{skipped}  ·  Ctrl+F 筛选",
                    dir.entries.len()
                ),
            );
        }
    }

    unsafe fn poll(&mut self, hwnd: HWND) {
        if let Some(update) = self
            .monitor
            .as_ref()
            .and_then(|m| m.updates.try_iter().last())
        {
            self.render_metrics(Some(update));
        }
        let Some(worker) = &self.session else {
            return;
        };
        let event = match worker.events.try_recv() {
            Ok(event) => event,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.session = None;
                self.busy = false;
                self.editing = false;
                self.stop = None;
                self.directory = None;
                self.clear_progress();
                self.switch(hwnd, false);
                self.populate();
                self.status("SSH 会话已结束。", FAILURE);
                return;
            }
        };
        if let Event::Progress(progress) = event {
            if let Some(detail) = &progress.detail {
                self.transfer_detail = Some(detail.clone());
            }
            self.progress = Some(progress);
            self.update_progress();
            return;
        }
        match &event {
            Event::Deleting(message) => {
                self.status(message, MUTED);
                return;
            }
            Event::Connection(connected) => {
                self.terminal.set_connected(hwnd, *connected);
                self.layout(hwnd);
                self.directory_status();
                return;
            }
            Event::UploadConflict {
                name,
                overwrite,
                directory,
                reply,
            } => {
                if !self.stop.as_ref().is_some_and(Stop::cancelled) {
                    let choice = dialog::collision(hwnd, name, *overwrite, true, *directory);
                    let _ = reply.send(choice);
                }
                return;
            }
            Event::EditConflict(name, overwrite) => {
                let choice = dialog::conflict(hwnd, name, *overwrite);
                let _ = worker.commands.send(choice);
                return;
            }
            Event::EditSaved(name) => {
                self.edit_failed = false;
                self.set_status_color(STATUS_TEXT_SUCCESS);
                self.edit_status = format!("已回传 · {name}");
                if self.stop.is_none() {
                    label(self.status, &self.edit_status);
                }
                return;
            }
            Event::EditFinished(name) => {
                self.editing = false;
                self.edit_failed = false;
                self.set_status_color(STATUS_TEXT_SUCCESS);
                self.edit_status.clear();
                self.layout(hwnd);
                self.selection_changed();
                label(self.status, &format!("编辑结束 · 已清理 {name}"));
                return;
            }
            Event::EditKept(path) => {
                self.editing = false;
                self.edit_failed = false;
                self.edit_status.clear();
                self.layout(hwnd);
                self.selection_changed();
                self.status("已结束监视，保留本地副本。", MUTED);
                MessageBoxW(
                    hwnd,
                    wide(path).as_ptr(),
                    wide("本地工作副本").as_ptr(),
                    MB_OK,
                );
                return;
            }
            Event::EditFailed(message) => {
                self.edit_failed = true;
                self.set_status_color(FAILURE);
                self.edit_status.clone_from(message);
                if self.stop.is_none() {
                    label(self.status, message);
                }
                error(hwnd, message);
                return;
            }
            _ => {}
        }
        self.busy = false;
        self.set_status_color(MUTED);
        self.pulse = None;
        let transferring = self.stop.take().is_some();
        match event {
            Event::Ready(dir, monitor) => {
                self.directory = Some(dir);
                self.monitor = Some(monitor);
                self.render_metrics(None);
                self.switch(hwnd, true);
                self.render_directory();
                #[cfg(feature = "verify-ui")]
                if verify_port().is_some() {
                    match std::env::args().nth(3).as_deref() {
                        Some("edit") => self.open_file(hwnd, "SftPier-verify-edit.txt"),
                        Some("transfers") => {
                            if let Some(entry) = self
                                .directory
                                .as_ref()
                                .and_then(|dir| {
                                    dir.entries.iter().find(|entry| entry.name == "archive.bin")
                                })
                                .cloned()
                            {
                                self.launch_transfer(
                                    hwnd,
                                    Transfer::Download {
                                        entries: vec![entry],
                                        source: "/".into(),
                                        target: self.profiles.base.clone(),
                                    },
                                );
                            }
                        }
                        Some("unknown") => self.open_file(hwnd, "archive.bin"),
                        Some("upload") => {
                            let file = self.profiles.base.join("README.txt");
                            if std::fs::write(&file, b"upload test").is_ok() {
                                self.launch_transfer(
                                    hwnd,
                                    Transfer::Upload {
                                        paths: vec![file],
                                        target: "/".into(),
                                    },
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
            Event::Browsed(dir) => {
                if self
                    .directory
                    .as_ref()
                    .is_some_and(|old| old.path != dir.path)
                {
                    self.hide_filter();
                    self.layout(hwnd);
                    SetFocus(self.list);
                }
                self.directory = Some(dir);
                self.render_directory();
            }
            Event::Changed {
                directory,
                name,
                action,
            } => {
                let highlight = directory
                    .entries
                    .iter()
                    .position(|entry| entry.name == name);
                self.directory = Some(directory);
                self.render_directory();
                if let Some(index) =
                    highlight.and_then(|index| self.filtered.iter().position(|item| *item == index))
                {
                    SendMessageW(self.list, LVM_ENSUREVISIBLE, index, 0);
                    self.pulse = Some((index, std::time::Instant::now()));
                    if !animations() {
                        self.pulse = None;
                    }
                    invalidate(self.list);
                }
                self.status(&format!("{action} · {name}"), STATUS_TEXT_SUCCESS);
            }
            Event::Transferred { count, directory } => {
                if let Some(dir) = directory.filter(|_| !self.dragging_out) {
                    self.directory = Some(dir);
                    self.render_directory();
                }
                if let Some(progress) = &mut self.progress {
                    progress.done = progress.count;
                    progress.bytes = progress.total;
                }
                self.update_progress();
                self.completed = Some(std::time::Instant::now());
                if self.dragging_out {
                    self.status("文件已就绪，交由 Windows 复制…", MUTED);
                } else {
                    let route = self.progress.as_ref().and_then(|p| p.route).unwrap_or("");
                    let fallback = self.progress.as_ref().is_some_and(|p| p.detail.is_some());
                    self.status(
                        &if fallback {
                            format!("传输完成 · SFTP 回退 · {count} 项")
                        } else {
                            format!("传输完成 · {route}{count} 个项目")
                        },
                        STATUS_TEXT_SUCCESS,
                    );
                }
            }
            Event::OpenCancelled => {
                self.selection_changed();
                self.directory_status();
            }
            Event::EditOpened(name) => {
                self.editing = true;
                self.edit_failed = false;
                self.edit_status = format!("正在监视保存 · {name}");
                label(self.status, &self.edit_status);
                self.layout(hwnd);
                self.selection_changed();
            }
            Event::Connection(_)
            | Event::Deleting(_)
            | Event::Progress(_)
            | Event::UploadConflict { .. }
            | Event::EditConflict(..)
            | Event::EditSaved(_)
            | Event::EditFinished(_)
            | Event::EditFailed(_)
            | Event::EditKept(_) => unreachable!(),
            Event::MutationFailed { directory, message } => {
                if let Some(dir) = directory {
                    self.directory = Some(dir);
                    self.render_directory();
                }
                self.selection_changed();
                self.status(message.lines().next().unwrap_or("删除中断"), FAILURE);
                error(hwnd, &message);
            }
            Event::Failed(message) => {
                if transferring {
                    self.transfer_detail = Some(message.clone());
                }
                self.clear_progress();
                if self.directory.is_none() {
                    self.session = None;
                }
                self.selection_changed();
                let cancelled =
                    message.contains("已取消") || message.contains("另一窗口已中止传输。");
                self.status(
                    if cancelled && (message.contains("暂存") || message.contains("未能清理"))
                    {
                        "传输已取消 · 有暂存待清理"
                    } else {
                        message.lines().next().unwrap_or("连接失败")
                    },
                    if cancelled { MUTED } else { FAILURE },
                );
                if !cancelled {
                    error(hwnd, &message);
                }
            }
        }
    }

    unsafe fn browse(&mut self, path: String) {
        self.set_status_color(MUTED);
        if self.busy || path.is_empty() || path.contains(['\\', '\0']) {
            return;
        }
        if let Some(worker) = &self.session
            && worker.commands.send(Command::Browse(path)).is_ok()
        {
            self.busy = true;
            self.selection_changed();
            label(self.status, "正在读取目录…");
        }
    }

    unsafe fn clear_progress(&mut self) {
        self.completed = None;
        if self.progress.take().is_some() {
            ShowWindow(self.progress_bar, SW_HIDE);
        }
    }

    unsafe fn launch_transfer(&mut self, hwnd: HWND, transfer: Transfer) {
        if self.busy {
            return;
        }
        let (Some(worker), Some(dir)) = (&self.session, &self.directory) else {
            return;
        };
        let stop = Stop::default();
        if worker
            .commands
            .send(Command::Transfer {
                current: dir.path.clone(),
                transfer,
                stop: stop.clone(),
            })
            .is_err()
        {
            return;
        }
        self.set_status_color(MUTED);
        self.transfer_detail = None;
        self.stop = Some(stop);
        self.busy = true;
        self.progress = Some(Progress {
            route: None,
            item: "正在扫描…".into(),
            bytes: 0,
            total: 0,
            done: 0,
            count: 0,
            detail: None,
            cleaning: false,
        });
        self.completed = None;
        self.shown_progress = 0;
        SetWindowLongPtrW(self.progress_bar, GWLP_USERDATA, 0);
        ShowWindow(self.progress_bar, SW_SHOW);
        self.layout(hwnd);
        self.selection_changed();
        self.update_progress();
    }

    unsafe fn update_progress(&self) {
        if let Some(p) = &self.progress {
            if p.cleaning {
                label(self.status, &p.item);
            } else if self.stop.as_ref().is_some_and(Stop::cancelled) {
                label(self.status, "正在取消传输…");
            } else if p.count == 0 || p.item == "打包失败，改用 SFTP" {
                label(self.status, &p.item);
            } else if p.detail.is_some() && !p.item.starts_with("打包") {
                label(
                    self.status,
                    &format!("{} / {} · SFTP 回退", bytes(p.bytes), bytes(p.total)),
                );
            } else {
                label(
                    self.status,
                    &format!(
                        "{} / {} · {} / {} · {}",
                        p.done,
                        p.count,
                        bytes(p.bytes),
                        bytes(p.total),
                        if p.item.starts_with("打包中转 ·") {
                            "打包中转"
                        } else if p.item.starts_with("打包传输 ·") {
                            "打包传输"
                        } else {
                            &p.item
                        }
                    ),
                );
            }
        }
    }

    unsafe fn tick_progress(&mut self) {
        if self
            .completed
            .is_some_and(|time| time.elapsed().as_millis() > 1600)
        {
            self.clear_progress();
            if !self.busy && text(self.status).starts_with("传输完成 ·") {
                self.directory_status();
            }
            return;
        }
        let Some(p) = &self.progress else {
            return;
        };
        let target = if p.total > 0 {
            (10_000.0 * p.bytes as f64 / p.total as f64).min(10_000.0) as u32
        } else {
            p.done
                .saturating_mul(10_000)
                .checked_div(p.count)
                .unwrap_or(0) as u32
        };
        if target != self.shown_progress {
            self.shown_progress = if animations() && target > self.shown_progress {
                self.shown_progress + (target - self.shown_progress).div_ceil(2)
            } else {
                target
            };
            SetWindowLongPtrW(
                self.progress_bar,
                GWLP_USERDATA,
                self.shown_progress as isize,
            );
            invalidate(self.progress_bar);
        }
    }

    unsafe fn transfer_command(&mut self, hwnd: HWND, id: u16) {
        if matches!(id, CANCEL_TRANSFER | FORCE_TRANSFER) {
            if let Some(stop) = &self.stop {
                if id == FORCE_TRANSFER {
                    stop.force();
                } else {
                    stop.cancel();
                }
            }
            self.update_progress();
            return;
        }
        if self.busy {
            return;
        }
        let Some(dir) = &self.directory else {
            return;
        };
        let operation = if id == DOWNLOAD {
            let entries: Vec<_> = selected(self.list)
                .into_iter()
                .filter_map(|i| self.entry(i).cloned())
                .collect();
            if entries.is_empty() {
                return;
            }
            drop_target::select_folder(hwnd).map(|target| Transfer::Download {
                entries,
                target,
                source: dir.path.clone(),
            })
        } else {
            choose_file(hwnd, "选择要上传的文件").map(|path| Transfer::Upload {
                paths: vec![path],
                target: dir.path.clone(),
            })
        };
        if let Some(transfer) = operation {
            self.launch_transfer(hwnd, transfer);
        }
    }

    unsafe fn hit_row(&self, point: POINT) -> Option<usize> {
        let mut hit = LVHITTESTINFO {
            pt: point,
            ..Default::default()
        };
        ScreenToClient(self.list, &mut hit.pt);
        let index = SendMessageW(
            self.list,
            LVM_SUBITEMHITTEST,
            0,
            &mut hit as *mut _ as isize,
        );
        usize::try_from(index).ok()
    }

    unsafe fn drop_directory(&self, point: POINT) -> Option<usize> {
        self.hit_row(point)
            .filter(|i| self.entry(*i).is_some_and(remote::Entry::dir))
    }

    unsafe fn drag_state(&mut self, hwnd: HWND, drag: Option<Option<usize>>) {
        if self.drag != drag {
            self.set_status_color(MUTED);
            self.drag = drag;
            label(
                self.status,
                &match drag {
                    Some(Some(index)) => {
                        format!("释放以复制到 {}", self.entry(index).unwrap().name)
                    }
                    Some(None) => "释放以复制到当前目录".into(),
                    None => self
                        .directory
                        .as_ref()
                        .map(|d| format!("已连接 · {} 个项目", d.entries.len()))
                        .unwrap_or_default(),
                },
            );
            invalidate(self.list);
            invalidate(hwnd);
        }
    }

    unsafe fn open_file(&mut self, hwnd: HWND, name: &str) {
        if self.busy || self.editing {
            return;
        }
        let (Some(worker), Some(dir)) = (&self.session, &self.directory) else {
            return;
        };
        if !crate::editor::supported(name) {
            let question = format!(
                "轻栈不支持直接打开“{name}”。\n\n是否通过 Windows「打开方式」选择应用进行编辑？保存后会自动回传。请仅打开可信文件。"
            );
            if MessageBoxW(
                hwnd,
                wide(&question).as_ptr(),
                wide("选择打开方式").as_ptr(),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
            ) != IDYES
            {
                return;
            }
        }
        if worker
            .commands
            .send(Command::Open {
                directory: dir.path.clone(),
                name: name.to_owned(),
            })
            .is_ok()
        {
            self.busy = true;
            self.selection_changed();
            label(self.status, "正在下载并打开…");
        }
    }

    unsafe fn end_edit(&mut self, hwnd: HWND) {
        if !self.editing {
            return;
        }
        if self.edit_failed {
            let question = format!(
                "{}

结束监视并保留本地副本？",
                self.edit_status
            );
            if MessageBoxW(
                hwnd,
                wide(&question).as_ptr(),
                wide("保留本地副本").as_ptr(),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
            ) == IDYES
                && let Some(worker) = &self.session
            {
                let _ = worker.commands.send(Command::KeepEdit);
            }
            return;
        }
        let question = "请先在编辑器内保存需要回传的更改并关闭该文件。确认结束编辑会话？";
        if MessageBoxW(
            hwnd,
            wide(question).as_ptr(),
            wide("结束编辑").as_ptr(),
            MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
        ) == IDYES
            && let Some(worker) = &self.session
        {
            let _ = worker.commands.send(Command::FinishEdit);
            label(self.status, "正在检查最终保存并清理…");
        }
    }

    unsafe fn chosen(&self) -> Option<&remote::Entry> {
        let indices = selected(self.list);
        if indices.len() == 1 {
            self.entry(indices[0])
        } else {
            None
        }
    }

    unsafe fn mutate(&mut self, hwnd: HWND, id: u16) {
        if self.busy {
            return;
        }
        let Some(dir) = &self.directory else {
            return;
        };
        let action = match id {
            CREATE_FILE => dialog::name(hwnd, "新建文件", "").map(Mutation::Create),
            RENAME => self.chosen().and_then(|entry| {
                dialog::name(hwnd, "重命名", &entry.name).map(|to| Mutation::Rename {
                    from: entry.name.clone(),
                    to,
                })
            }),
            COPY => self
                .chosen()
                .filter(|entry| entry.file() || entry.dir())
                .map(|entry| Mutation::Copy(entry.name.clone())),
            REMOVE => {
                let names: Vec<_> = selected(self.list)
                    .into_iter()
                    .filter_map(|i| self.entry(i).map(|entry| entry.name.clone()))
                    .collect();
                let question = match names.as_slice() {
                    [] => return,
                    [name] => {
                        format!("永久删除远程项目“{name}”？如果是文件夹，其中的内容也会删除。")
                    }
                    names => format!("永久删除选中的 {} 个远程项目及其中的内容？", names.len()),
                };
                (MessageBoxW(
                    hwnd,
                    wide(&question).as_ptr(),
                    wide("删除远程项目").as_ptr(),
                    MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                ) == IDYES)
                    .then_some(Mutation::Delete(names))
            }
            _ => return,
        };
        if let Some(action) = action
            && let Some(session) = &self.session
            && session
                .commands
                .send(Command::Mutate {
                    directory: dir.path.clone(),
                    action,
                })
                .is_ok()
        {
            self.busy = true;
            self.selection_changed();
            let message = match id {
                REMOVE => "正在删除远程项目…",
                COPY => "正在复制远程项目…",
                RENAME => "正在重命名…",
                _ => "正在新建文件…",
            };
            self.status(message, MUTED);
        }
    }

    unsafe fn context_menu(&self, hwnd: HWND, lp: LPARAM) {
        if self.directory.is_none() || (self.busy && self.stop.is_none()) {
            return;
        }
        let mut x = (lp as u16 as i16) as i32;
        let mut y = ((lp >> 16) as u16 as i16) as i32;
        let keyboard = x == -1 && y == -1;
        let indices = selected(self.list);
        if keyboard {
            let mut bounds = RECT::default();
            if let Some(&index) = indices.first() {
                SendMessageW(
                    self.list,
                    LVM_GETITEMRECT,
                    index,
                    &mut bounds as *mut _ as isize,
                );
                let mut anchor = POINT {
                    x: bounds.left,
                    y: bounds.bottom,
                };
                ClientToScreen(self.list, &mut anchor);
                x = anchor.x + scale(hwnd, 24);
                y = anchor.y;
            } else {
                GetWindowRect(self.list, &mut bounds);
                x = bounds.left + scale(hwnd, 24);
                y = bounds.top + scale(hwnd, 32);
            }
        }
        let hit = if keyboard {
            indices.first().copied()
        } else {
            self.hit_row(POINT { x, y })
        };
        let menu = CreatePopupMenu();
        let add = |id, title| {
            AppendMenuW(menu, MF_STRING, id as usize, wide(title).as_ptr());
        };
        if self.stop.is_some() {
            add(CANCEL_TRANSFER, "取消传输");
            add(FORCE_TRANSFER, "强制结束传输");
        } else if let Some(index) = hit {
            let already_selected = indices.contains(&index);
            if !already_selected {
                let state = LVITEMW {
                    stateMask: LVIS_SELECTED | LVIS_FOCUSED,
                    ..Default::default()
                };
                SendMessageW(
                    self.list,
                    LVM_SETITEMSTATE,
                    usize::MAX,
                    &state as *const _ as isize,
                );
                select(self.list, index);
            }
            let entries = if already_selected {
                indices.as_slice()
            } else {
                std::slice::from_ref(&index)
            };
            if let [index] = entries
                && let Some(entry) = self.entry(*index)
            {
                if entry.dir() {
                    add(OPEN_FOLDER, "打开文件夹");
                } else if entry.file() && !self.editing {
                    add(OPEN, "打开");
                }
                add(RENAME, "重命名");
                if entry.file() || entry.dir() {
                    add(COPY, "原地复制");
                }
            }
            if entries.iter().all(|i| {
                self.entry(*i)
                    .is_some_and(|entry| entry.file() || entry.dir())
            }) {
                add(DOWNLOAD, "下载所选");
            }
            add(REMOVE, "删除");
        } else {
            add(CREATE_FILE, "新建文件");
            add(UPLOAD, "上传文件");
        }
        if self.transfer_detail.is_some() {
            add(TRANSFER_DETAIL, "查看传输详情");
        }
        if !self.busy {
            add(FIND, "筛选当前目录\tCtrl+F");
        }
        if self.editing && !self.busy {
            add(
                END_EDIT,
                if self.edit_failed {
                    "保留编辑副本"
                } else {
                    "结束编辑"
                },
            );
        }
        let choice = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            x,
            y,
            0,
            hwnd,
            std::ptr::null(),
        );
        DestroyMenu(menu);
        if choice != 0 {
            PostMessageW(hwnd, WM_COMMAND, choice as usize, 0);
        }
    }

    unsafe fn command(&mut self, hwnd: HWND, id: u16) {
        if id == TRANSFER_DETAIL {
            if let Some(detail) = &self.transfer_detail {
                MessageBoxW(
                    hwnd,
                    wide(detail).as_ptr(),
                    wide("传输详情").as_ptr(),
                    MB_OK,
                );
            }
            return;
        }
        if id == FIND {
            let field = if self.directory.is_some() {
                self.filtering = true;
                ShowWindow(self.filter, SW_SHOW);
                ShowWindow(self.close_filter, SW_SHOW);
                self.layout(hwnd);
                self.filter
            } else {
                self.search
            };
            SetFocus(field);
            SendMessageW(field, EM_SETSEL, 0, -1);
            return;
        }
        if let Some(dir) = &self.directory {
            match id {
                terminal::OPEN | terminal::RIGHT | terminal::BOTTOM | terminal::HIDE => {
                    if let Some(worker) = &self.session {
                        self.terminal
                            .command(hwnd, id, &worker.profile, &self.profiles.base);
                        self.layout(hwnd);
                    }
                }
                FILTER if self.filtering => self.render_directory(),
                CLOSE_FILTER if self.filtering => {
                    self.hide_filter();
                    self.render_directory();
                    self.layout(hwnd);
                    SetFocus(self.list);
                }
                BACK if self.stop.is_none() && !self.editing && !self.busy => {
                    self.clear_progress();
                    self.session = None;
                    self.directory = None;
                    self.filtered.clear();
                    self.busy = false;
                    self.switch(hwnd, false);
                    if !self.refresh_profiles() {
                        self.populate();
                    }
                }
                CREATE_FILE | RENAME | COPY | REMOVE => self.mutate(hwnd, id),
                UPLOAD | DOWNLOAD | CANCEL_TRANSFER | FORCE_TRANSFER => {
                    self.transfer_command(hwnd, id)
                }
                END_EDIT => self.end_edit(hwnd),
                OPEN => {
                    if let Some(entry) = self.chosen().filter(|e| e.file()) {
                        self.open_file(hwnd, &entry.name.clone());
                    }
                }
                UP => self.browse(remote::parent(&dir.path, dir.platform).to_owned()),
                REFRESH => self.browse(dir.path.clone()),
                GO => {
                    let mut input = text(self.path);
                    if dir.platform == Platform::Windows {
                        input = remote::windows_path(&input);
                    }
                    if input.starts_with('/') {
                        self.browse(input);
                    } else {
                        self.browse(remote::join(&dir.path, &input));
                    }
                }
                CONNECT | OPEN_FOLDER => {
                    if let Some(entry) = self.chosen() {
                        if entry.dir() {
                            self.browse(remote::join(&dir.path, &entry.name));
                        } else if entry.file() {
                            self.open_file(hwnd, &entry.name.clone());
                        }
                    }
                }
                _ => {}
            }
            return;
        }
        if self.busy && id != SEARCH {
            return;
        }
        let index = self.profile_index();
        let result = match id {
            ADD | EDIT => {
                if id == EDIT && index.is_none() {
                    return;
                }
                let index = if id == EDIT { index } else { None };
                let Some(profile) = dialog::profile(
                    hwnd,
                    &self.profiles.base,
                    index.map(|i| &self.profiles.items()[i]),
                ) else {
                    return;
                };
                self.profiles.change(index, Some(profile))
            }
            DELETE => {
                let Some(index) = index else {
                    return;
                };
                let name = &self.profiles.items()[index].name;
                if MessageBoxW(
                    hwnd,
                    wide(&format!("删除连接 “{name}”？")).as_ptr(),
                    wide("删除连接").as_ptr(),
                    MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
                ) != IDYES
                {
                    return;
                }
                self.profiles.change(Some(index), None)
            }
            CONNECT => {
                if let Some(index) = index
                    && !self.refresh_profiles()
                {
                    self.start_connection(self.profiles.items()[index].clone());
                }
                return;
            }
            SEARCH => {
                self.populate();
                return;
            }
            _ => return,
        };
        match result {
            Ok(()) => {
                self.populate();
                label(self.status, "连接列表已保存。");
            }
            Err(e) => {
                self.filtered.clear();
                self.populate();
                error(hwnd, &e.to_string());
            }
        }
    }
}

unsafe fn drag_out(hwnd: HWND, cell: &RefCell<App>) {
    if GetAsyncKeyState(VK_LBUTTON as i32) >= 0 {
        return;
    }
    let (base, source, entries) = {
        let mut app = cell.borrow_mut();
        let Some(dir) = &app.directory else {
            return;
        };
        if app.busy || app.dragging_out {
            return;
        }
        let entries: Vec<_> = selected(app.list)
            .into_iter()
            .filter_map(|index| app.entry(index).cloned())
            .collect();
        if entries.is_empty() || entries.iter().any(|entry| !entry.dir() && !entry.file()) {
            return;
        }
        let args = (app.profiles.base.clone(), dir.path.clone(), entries);
        app.dragging_out = true;
        app.status("拖到其他轻栈窗口或 Windows 文件夹", MUTED);
        args
    };

    let names = entries.iter().map(|entry| entry.name.clone()).collect();
    let peer_source = source.clone();
    let result = drop_target::drag_files(hwnd, move || {
        let data = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<App>;
        let cell = data.as_ref()?;
        let staged = match drop_target::Staged::create(&base, &entries) {
            Ok(staged) => staged,
            Err(e) => {
                cell.borrow_mut()
                    .status(&format!("无法准备拖出：{e}"), FAILURE);
                return None;
            }
        };
        let mut app = cell.borrow_mut();
        app.launch_transfer(
            hwnd,
            Transfer::Download {
                entries: entries.clone(),
                source: source.clone(),
                target: staged.folder.clone(),
            },
        );
        if !app.busy {
            app.status("无法开始拖出下载。", FAILURE);
            return None;
        }
        drop(app);
        loop {
            let mut msg = MSG::default();
            // OLE owns keyboard and mouse input during a drag. Leave those messages
            // queued so a release or Escape during the download reaches its loop.
            while PeekMessageW(&mut msg, hwnd, WM_TIMER, WM_TIMER, PM_REMOVE) != 0 {
                DispatchMessageW(&msg);
            }
            while PeekMessageW(&mut msg, hwnd, WM_CLOSE, WM_CLOSE, PM_REMOVE) != 0 {
                DispatchMessageW(&msg);
            }
            RedrawWindow(
                hwnd,
                std::ptr::null(),
                null_mut(),
                RDW_UPDATENOW | RDW_ALLCHILDREN,
            );
            let app = cell.borrow();
            if app.close_after_drag {
                return None;
            }
            if !app.busy {
                return (app.status_color() != FAILURE
                    && staged.files.iter().all(|file| file.exists()))
                .then_some(staged);
            }
            drop(app);
            if GetAsyncKeyState(VK_ESCAPE as i32) < 0
                && let Some(stop) = &cell.borrow().stop
            {
                stop.force();
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
    });
    let mut app = cell.borrow_mut();
    app.dragging_out = false;
    if app.close_after_drag {
        PostMessageW(hwnd, WM_CLOSE, 0, 0);
        return;
    }
    app.clear_progress();
    if app.status_color() != FAILURE {
        match result {
            Ok(drop_target::Outcome::Peer(pipe)) => {
                app.launch_transfer(
                    hwnd,
                    Transfer::Send {
                        pipe,
                        source: peer_source,
                        names,
                    },
                );
            }
            Ok(drop_target::Outcome::Explorer) => {
                app.status("已交给 Windows 复制", STATUS_TEXT_SUCCESS)
            }
            Ok(drop_target::Outcome::Cancelled) => app.status("已取消拖出", MUTED),
            Err(e) => app.status(&format!("拖出失败：{e}"), FAILURE),
        }
    }
}

const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];

fn size_unit(size: u64) -> usize {
    (size.max(1).ilog2() as usize / 10).min(UNITS.len() - 1)
}

// Both views need just one decimal digit. Keep the same ties-to-even rounding
// without pulling the general floating-point formatter into the executable.
fn scaled(size: u64, unit: usize) -> String {
    let divisor = 1u64 << (unit * 10);
    let tenths = (size as f64 * 10.0 / divisor as f64).round_ties_even() as u64;
    format!("{}.{}", tenths / 10, tenths % 10)
}

fn bytes(size: u64) -> String {
    let unit = size_unit(size);
    if unit == 0 {
        format!("{size} B")
    } else {
        format!("{} {}", scaled(size, unit), UNITS[unit])
    }
}

fn usage(name: &str, value: Option<Usage>) -> (String, String) {
    let Some(Usage { used, total }) = value else {
        return (name.into(), "—".into());
    };
    let percent = (used as f64 * 100.0 / total as f64).round() as u64;
    let unit = size_unit(total).max(2);
    (
        format!("{name} {percent}%"),
        format!(
            "{} / {} {}",
            scaled(used, unit),
            scaled(total, unit),
            UNITS[unit]
        ),
    )
}

unsafe fn draw_metrics(item: &DRAWITEMSTRUCT) {
    let width = item.rcItem.right - item.rcItem.left;
    let height = item.rcItem.bottom - item.rcItem.top;
    let dc = CreateCompatibleDC(item.hDC);
    if dc.is_null() {
        return;
    }
    let bitmap = CreateCompatibleBitmap(item.hDC, width, height);
    if bitmap.is_null() {
        DeleteDC(dc);
        return;
    }
    let previous = SelectObject(dc, bitmap);
    let bounds = RECT {
        right: width,
        bottom: height,
        ..Default::default()
    };
    fill(dc, &bounds, PANEL);
    let border = CreateSolidBrush(BORDER);
    FrameRect(dc, &bounds, border);
    DeleteObject(border);
    let s = |n| scale(item.hwndItem, n);
    let font = SendMessageW(item.hwndItem, WM_GETFONT, 0, 0) as HFONT;
    let summary = text(item.hwndItem);
    let mut lines = summary.lines();
    let draw = |text, x, y, width, color| {
        paint_text(
            dc,
            &mut RECT {
                left: x,
                top: y,
                right: x + width,
                bottom: y + s(22),
            },
            text,
            font,
            color,
            DT_SINGLELINE | DT_VCENTER,
        );
    };
    let inner = bounds.right - bounds.left - s(24);
    let mut x = bounds.left + s(12);
    draw(
        lines.next().unwrap_or_default(),
        x,
        bounds.top + s(6),
        inner,
        MUTED,
    );
    for share in [14, 30, 32, 24] {
        let width = inner * share / 100;
        draw(
            lines.next().unwrap_or_default(),
            x,
            bounds.top + s(32),
            width - s(8),
            MUTED,
        );
        draw(
            lines.next().unwrap_or_default(),
            x,
            bounds.top + s(52),
            width - s(8),
            INK,
        );
        x += width;
    }
    BitBlt(
        item.hDC,
        item.rcItem.left,
        item.rcItem.top,
        width,
        height,
        dc,
        0,
        0,
        SRCCOPY,
    );
    SelectObject(dc, previous);
    DeleteObject(bitmap);
    DeleteDC(dc);
}

impl Drop for App {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.normal);
            DeleteObject(self.title);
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
        SetTimer(hwnd, POLL, 45, None);
        #[cfg(feature = "verify-ui")]
        if let Some(port) = verify_port() {
            let mut profile = Profile::new(
                "本地验收服务器".into(),
                "127.0.0.1".into(),
                port,
                "fixture".into(),
                "/".into(),
                zeroize::Zeroizing::new("loopback-fixture".into()),
                None,
            )
            .unwrap();
            if std::env::args().nth(3).as_deref() == Some("monitor-windows") {
                profile.platform = Platform::Windows;
            }
            let cell = &*(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<App>);
            cell.borrow_mut().start_connection(profile);
        }
        return 0;
    }
    // SetWindowText can repaint synchronously while App is already borrowed.
    if msg == WM_CTLCOLORSTATIC && GetDlgCtrlID(lp as HWND) == i32::from(STATUS) {
        let dc = wp as HDC;
        SetTextColor(dc, GetWindowLongPtrW(lp as HWND, GWLP_USERDATA) as u32);
        SetBkColor(dc, CANVAS);
        SetDCBrushColor(dc, CANVAS);
        return GetStockObject(DC_BRUSH) as isize;
    }
    // Owner drawing can occur synchronously during layout and EnableWindow.
    if msg == WM_DRAWITEM && lp != 0 {
        let item = &*(lp as *const DRAWITEMSTRUCT);
        if item.CtlID == u32::from(PROGRESS) {
            let mut bar = item.rcItem;
            let progress = GetWindowLongPtrW(item.hwndItem, GWLP_USERDATA) as i32;
            bar.right = bar.right * progress / 10_000;
            fill(item.hDC, &bar, ROSE);
            bar.left = bar.right;
            bar.right = item.rcItem.right;
            fill(item.hDC, &bar, BLUSH);
            return 1;
        }
        if item.CtlID == u32::from(CLOSE_FILTER) {
            let focused = item.itemState & (ODS_SELECTED | ODS_FOCUS) != 0;
            fill(item.hDC, &item.rcItem, if focused { BLUSH } else { PANEL });
            let font = SendMessageW(item.hwndItem, WM_GETFONT, 0, 0) as HFONT;
            paint_text(
                item.hDC,
                &mut item.rcItem.clone(),
                "×",
                font,
                INK,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            return 1;
        }
        if item.CtlType == ODT_BUTTON {
            if item.CtlID == u32::from(terminal::OPEN) {
                terminal::draw_button(item);
            } else {
                draw_button(item, matches!(item.CtlID as u16, ADD | CONNECT));
            }
            return 1;
        }
        if item.CtlID == u32::from(MONITOR) {
            draw_metrics(item);
            return 1;
        }
    }
    if !data.is_null() && msg == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(Box::from_raw(data));
    } else if msg == DRAG_OUT
        && let Some(cell) = data.as_ref()
    {
        drag_out(hwnd, cell);
        return 0;
    } else if let Some(cell) = data.as_ref()
        && let Ok(mut app) = cell.try_borrow_mut()
    {
        match msg {
            WM_SETCURSOR | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE | WM_CANCELMODE
            | WM_CAPTURECHANGED
                if app.terminal.mouse(hwnd, msg, wp, lp) =>
            {
                if msg == WM_SETCURSOR {
                    return 1;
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
                return 0;
            }
            WM_ACTIVATE
                if wp as u16 != WA_INACTIVE as u16 && app.directory.is_none() && !app.busy =>
            {
                app.refresh_profiles();
            }
            WM_COMMAND => {
                if app.dragging_out && !matches!(wp as u16, CANCEL_TRANSFER | FORCE_TRANSFER) {
                    return 0;
                }
                let id = wp as u16;
                if !matches!(id, SEARCH | FILTER) || (wp >> 16) as u32 == EN_CHANGE {
                    app.command(hwnd, id);
                }
                return 0;
            }
            WM_TIMER if wp == POLL => {
                app.poll(hwnd);
                app.tick_progress();
                app.hover();
                if let Some((_, time)) = app.pulse {
                    if time.elapsed().as_millis() >= 200 {
                        app.pulse = None;
                    }
                    invalidate(app.list);
                }
                return 0;
            }
            drop_target::DRAG if app.directory.is_some() && !app.busy && !app.dragging_out => {
                let item = app.drop_directory(*(lp as *const POINT));
                app.drag_state(hwnd, Some(item));
                return 1;
            }
            drop_target::LEAVE => {
                app.drag_state(hwnd, None);
                return 0;
            }
            drop_target::DROP if !app.busy && !app.dragging_out => {
                let drop = &mut *(lp as *mut drop_target::Files);
                let selected = app.drop_directory(drop.point);
                if let Some(dir) = &app.directory {
                    let target = selected
                        .map(|i| remote::join(&dir.path, &app.entry(i).unwrap().name))
                        .unwrap_or_else(|| dir.path.clone());
                    let transfer = match drop.peer.take() {
                        Some(pipe) => Transfer::Receive { pipe, target },
                        None => Transfer::Upload {
                            paths: std::mem::take(&mut drop.paths),
                            target,
                        },
                    };
                    app.launch_transfer(hwnd, transfer);
                    return app.busy as isize;
                }
            }
            WM_CONTEXTMENU if wp as HWND == app.list => {
                app.context_menu(hwnd, lp);
                return 0;
            }
            WM_NOTIFY => {
                let notice = &*(lp as *const NMHDR);
                if notice.hwndFrom == app.list {
                    match notice.code {
                        NM_DBLCLK => {
                            PostMessageW(hwnd, WM_COMMAND, CONNECT as usize, 0);
                            return 0;
                        }
                        LVN_BEGINDRAG if app.directory.is_some() && !app.busy => {
                            PostMessageW(hwnd, DRAG_OUT, 0, 0);
                            return 0;
                        }
                        LVN_ITEMCHANGED => {
                            app.selection_changed();
                            return 0;
                        }
                        LVN_KEYDOWN => {
                            if (*(lp as *const NMLVKEYDOWN)).wVKey == VK_F2 {
                                let command = if app.directory.is_some() {
                                    RENAME
                                } else {
                                    EDIT
                                };
                                PostMessageW(hwnd, WM_COMMAND, command as usize, 0);
                                return 0;
                            }
                        }
                        NM_CUSTOMDRAW => {
                            let draw = &mut *(lp as *mut NMLVCUSTOMDRAW);
                            match draw.nmcd.dwDrawStage {
                                CDDS_PREPAINT => return CDRF_NOTIFYITEMDRAW as isize,
                                CDDS_ITEMPREPAINT => {
                                    draw.clrText = INK;
                                    let background = if draw.nmcd.dwItemSpec.is_multiple_of(2) {
                                        PANEL
                                    } else {
                                        CANVAS
                                    };
                                    draw.clrTextBk = app
                                        .pulse
                                        .filter(|(index, _)| *index == draw.nmcd.dwItemSpec)
                                        .map_or(background, |(_, start)| {
                                            blend(
                                                background,
                                                BLUSH,
                                                1.0 - (start.elapsed().as_secs_f32() / 0.2)
                                                    .min(1.0),
                                            )
                                        });
                                    if app.hovered == Some(draw.nmcd.dwItemSpec) {
                                        let amount = if animations() {
                                            (app.hover_started.elapsed().as_secs_f32() / 0.16)
                                                .min(1.0)
                                        } else {
                                            1.0
                                        };
                                        draw.clrTextBk = blend(draw.clrTextBk, BLUSH, amount);
                                    }
                                    if app.drag.flatten() == Some(draw.nmcd.dwItemSpec) {
                                        draw.clrTextBk = BLUSH;
                                    }
                                    return CDRF_NEWFONT as isize;
                                }
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
            }
            WM_SIZE => {
                if wp != SIZE_MINIMIZED as usize {
                    app.layout(hwnd);
                }
                return 0;
            }
            WM_DPICHANGED => {
                let suggested = &*(lp as *const RECT);
                app.fonts(hwnd);
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                app.layout(hwnd);
                return 0;
            }
            WM_GETMINMAXINFO => {
                let limits = &mut *(lp as *mut MINMAXINFO);
                limits.ptMinTrackSize = app.terminal.minimum(hwnd);
                return 0;
            }
            WM_TIMER if wp == TIMER => {
                app.layout(hwnd);
                if app.entered.elapsed().as_millis() >= 160 {
                    KillTimer(hwnd, TIMER);
                }
                return 0;
            }
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                fill(dc, &paint.rcPaint, CANVAS);
                let s = |n| scale(hwnd, n);
                let client = app.terminal.files(hwnd);
                app.terminal.draw_grip(hwnd, dc);
                if app.filtering {
                    let pen = CreatePen(PS_SOLID, 1, ROSE);
                    let brush = CreateSolidBrush(PANEL);
                    let old_pen = SelectObject(dc, pen);
                    let old_brush = SelectObject(dc, brush);
                    RoundRect(
                        dc,
                        client.right - s(320),
                        s(23),
                        client.right - s(28),
                        s(62),
                        s(39),
                        s(39),
                    );
                    SelectObject(dc, old_pen);
                    SelectObject(dc, old_brush);
                    DeleteObject(pen);
                    DeleteObject(brush);
                }
                let mut title = RECT {
                    left: s(28),
                    top: s(22),
                    right: if app.filtering {
                        client.right - s(330)
                    } else {
                        client.right - s(28)
                    },
                    bottom: s(67),
                };
                let remote = app.directory.is_some();
                paint_text(
                    dc,
                    &mut title,
                    if remote {
                        "远程文件"
                    } else {
                        "连接管理"
                    },
                    app.title,
                    INK,
                    DT_SINGLELINE | DT_VCENTER,
                );
                let mut subtitle = RECT {
                    left: s(30),
                    top: s(68),
                    right: if remote { s(196) } else { s(150) },
                    bottom: s(92),
                };
                paint_text(
                    dc,
                    &mut subtitle,
                    if remote {
                        &app.session_name
                    } else {
                        "SSH / SFTP"
                    },
                    app.normal,
                    MUTED,
                    DT_SINGLELINE | DT_VCENTER,
                );
                if app.drag.is_some() {
                    let mut bounds = RECT::default();
                    GetWindowRect(app.list, &mut bounds);
                    MapWindowPoints(null_mut(), hwnd, (&mut bounds as *mut RECT).cast(), 2);
                    InflateRect(&mut bounds, 2, 2);
                    let brush = CreateSolidBrush(ROSE);
                    FrameRect(dc, &bounds, brush);
                    DeleteObject(brush);
                }
                EndPaint(hwnd, &paint);
                return 0;
            }
            WM_DESTROY => {
                app.registration.take();
                PostQuitMessage(0);
                return 0;
            }
            WM_CLOSE if app.dragging_out => {
                app.close_after_drag = true;
                if let Some(stop) = &app.stop {
                    stop.force();
                } else {
                    PostMessageW(hwnd, WM_CANCELMODE, 0, 0);
                }
                return 0;
            }
            WM_CLOSE if let Some(stop) = &app.stop => {
                let message = if app.editing {
                    "关闭窗口会中止传输和编辑回传。本地编辑副本会保留，远端可能留下部分传输文件。是否关闭？"
                } else {
                    "关闭窗口会中止传输，远端可能留下部分传输文件。是否关闭？"
                };
                if MessageBoxW(
                    hwnd,
                    wide(message).as_ptr(),
                    wide("关闭轻栈").as_ptr(),
                    MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                ) != IDYES
                {
                    return 0;
                }
                stop.force();
                // Destroy after releasing the RefCell guard. The worker has no
                // window handles and does not need to be joined by the UI.
                drop(app);
                DestroyWindow(hwnd);
                return 0;
            }
            WM_CLOSE if app.editing => {
                app.end_edit(hwnd);
                return 0;
            }
            WM_CLOSE if app.busy && app.directory.is_some() => return 0,
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

#[cfg(feature = "verify-ui")]
fn verify_port() -> Option<u16> {
    let mut args = std::env::args_os().skip(1);
    (args.next()? == "--verify-server").then_some(())?;
    args.next()?.to_str()?.parse().ok()
}

fn startup_profiles() -> io::Result<Profiles> {
    let port = match std::env::args_os()
        .nth(1)
        .as_deref()
        .and_then(|s| s.to_str())
    {
        Some("--verify-ui") => 0,
        Some("--verify-server") => {
            #[cfg(feature = "verify-ui")]
            {
                verify_port().ok_or(io::ErrorKind::InvalidInput)?
            }
            #[cfg(not(feature = "verify-ui"))]
            return Err(io::Error::other("请使用 verify-ui 功能构建回环验收版本。"));
        }
        _ => return Profiles::open(),
    };
    Profiles::open_at(
        std::env::current_dir()?
            .join(".work")
            .join(format!("verify-ui-{port}-{}", std::process::id())),
    )
}

pub fn run() -> io::Result<()> {
    unsafe {
        let _ole = drop_target::Ole::init()?;
        let controls = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES | ICC_STANDARD_CLASSES | ICC_PROGRESS_CLASS,
        };
        InitCommonControlsEx(&controls);
        register("SftPier.Main", Some(window))?;
        terminal::register_window()?;
        dialog::register_form()?;
        let mut profiles = Some(startup_profiles()?);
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
            (&mut profiles as *mut Option<Profiles>).cast(),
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
                _ => {
                    if terminal::dispatch(hwnd, &msg) {
                        continue;
                    }
                    if msg.message == WM_KEYDOWN
                        && msg.wParam == b'F' as usize
                        && GetKeyState(VK_CONTROL as i32) < 0
                    {
                        SendMessageW(hwnd, WM_COMMAND, FIND as usize, 0);
                    } else if msg.message == WM_KEYDOWN
                        && msg.wParam == VK_ESCAPE as usize
                        && IsWindowVisible(GetDlgItem(hwnd, FILTER as i32)) != 0
                    {
                        SendMessageW(hwnd, WM_COMMAND, CLOSE_FILTER as usize, 0);
                    } else if msg.message == WM_KEYDOWN
                        && msg.wParam == VK_RETURN as usize
                        && GetDlgCtrlID(msg.hwnd) == FILTER as i32
                    {
                        let list = GetDlgItem(hwnd, LIST as i32);
                        if SendMessageW(list, LVM_GETITEMCOUNT, 0, 0) > 0 {
                            SetFocus(list);
                            select(list, 0);
                        }
                    } else if msg.message == WM_KEYDOWN
                        && msg.wParam == VK_RETURN as usize
                        && GetDlgCtrlID(msg.hwnd) == PATH as i32
                    {
                        PostMessageW(hwnd, WM_COMMAND, GO as usize, 0);
                    } else if msg.message == WM_KEYDOWN
                        && msg.wParam == VK_RETURN as usize
                        && GetDlgCtrlID(msg.hwnd) == LIST as i32
                    {
                        PostMessageW(hwnd, WM_COMMAND, CONNECT as usize, 0);
                    } else if IsDialogMessageW(hwnd, &msg) == 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_sizes_and_monitor_share_binary_units() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bytes(1024), "1.0 KiB");
        assert_eq!(bytes(1280), "1.2 KiB");
        assert_eq!(bytes(1792), "1.8 KiB");
        assert_eq!(bytes(1 << 20), "1.0 MiB");
        assert_eq!(bytes(u64::MAX), "16777216.0 TiB");
        let sample = Usage {
            used: 1 << 29,
            total: 1 << 31,
        };
        assert_eq!(
            usage("RAM", Some(sample)),
            ("RAM 25%".into(), "0.5 / 2.0 GiB".into())
        );
        assert_eq!(usage("RAM", None).1, "—");
    }
}
