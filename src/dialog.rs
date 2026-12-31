#![allow(unsafe_op_in_unsafe_fn)]

use crate::{
    config::{Endpoint, Login, Platform, Profile},
    remote,
    win::*,
};
use std::{io, path::Path, ptr::null_mut, sync::mpsc, thread};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{
        Controls::{
            DRAWITEMSTRUCT, EM_EMPTYUNDOBUFFER, EM_GETPASSWORDCHAR, EM_SETCUEBANNER,
            EM_SETLIMITTEXT, EM_SETPASSWORDCHAR, EM_SETSEL,
        },
        Input::KeyboardAndMouse::*,
        WindowsAndMessaging::*,
    },
};
use zeroize::Zeroizing;

mod jumps;

#[derive(Clone, Copy)]
enum Field<'a> {
    Text,
    Password {
        key: bool,
        saved: Option<&'a Endpoint>,
    },
    KeyFile,
}
type Input<'a> = (&'a str, String, Field<'a>);

const ACCEPT: usize = 1;
const CANCEL: usize = 2;
const PLATFORM: usize = 3;
const OVERWRITE: usize = 4;
const USE_KEY: usize = 5;
const BROWSE_KEY: usize = 6;
const KEY_PATH: i32 = 106;
const TEST: usize = 7;
const STATUS: i32 = 8;
const DETAILS: usize = 9;
const PASSWORD: usize = 17;
const ADVANCED: usize = 18;
const REVEAL: usize = 19;
const ROW: i32 = 42;
const CLASS: &str = "SftPier.Form";

struct Connection<'a> {
    expanded: bool,
    jumps: Vec<Endpoint>,
    base: &'a Path,
    pending: Option<mpsc::Receiver<Result<(), String>>>,
    failure: Option<String>,
    platform: Platform,
    previous: Option<&'a Profile>,
}

type Validate<'a> = dyn Fn(HWND, &[HWND], Option<&Connection<'_>>) -> io::Result<()> + 'a;

#[derive(Clone, Copy)]
struct Conflict<'a> {
    name: &'a str,
    overwrite: bool,
    upload: bool,
}

struct Form<'a> {
    fields: Vec<Input<'a>>,
    edits: Vec<HWND>,
    validate: &'a Validate<'a>,
    connection: Option<Connection<'a>>,
    conflict: Option<Conflict<'a>>,
    choice: usize,
    font: HFONT,
    brush: HBRUSH,
}

pub unsafe fn register_form() -> io::Result<()> {
    register(CLASS, Some(dialog_proc))
}

pub unsafe fn profile(owner: HWND, base: &Path, previous: Option<&Profile>) -> Option<Profile> {
    let platform = previous.map_or(Platform::Linux, |p| p.platform);
    let (user, path) = platform.defaults();
    let mut fields = endpoint_fields(previous.map(|p| &p.target), user);
    fields.insert(
        0,
        ("名称", previous.map_or("", |p| &p.name).into(), Field::Text),
    );
    fields.insert(
        4,
        (
            "远程路径",
            previous.map_or(path, |p| &p.path).into(),
            Field::Text,
        ),
    );
    let result = std::cell::RefCell::new(None);
    form(
        owner,
        if previous.is_some() {
            "编辑连接"
        } else {
            "新建连接"
        },
        fields,
        Some(Connection {
            expanded: false,
            jumps: previous.map_or_default(|p| p.jumps.clone()),
            base,
            pending: None,
            failure: None,
            platform,
            previous,
        }),
        None,
        &|hwnd, controls, connection| {
            let p = connection.unwrap().read(hwnd, controls)?;
            result.replace(Some(p));
            Ok(())
        },
    );
    result.into_inner()
}

fn endpoint_fields<'a>(previous: Option<&'a Endpoint>, user: &str) -> Vec<Input<'a>> {
    let key = previous.and_then(|p| p.key_file.as_ref());
    vec![
        (
            "主机 / IP",
            previous.map_or("", |p| &p.host).into(),
            Field::Text,
        ),
        (
            "端口",
            previous.map_or(22, |p| p.port).to_string(),
            Field::Text,
        ),
        (
            "用户名",
            previous.map_or(user, |p| &p.user).into(),
            Field::Text,
        ),
        (
            "密码",
            String::new(),
            Field::Password {
                key: key.is_some(),
                saved: previous.filter(|p| p.key_file.is_none()),
            },
        ),
        (
            "私钥文件",
            key.map(|p| p.display().to_string()).unwrap_or_default(),
            Field::KeyFile,
        ),
    ]
}

unsafe fn read_port(edit: HWND) -> io::Result<u16> {
    text(edit)
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "端口必须介于 1 和 65535 之间。",
            )
        })
}

unsafe fn read_login(hwnd: HWND) -> Login {
    if checked(hwnd, USE_KEY) {
        Login::Key(
            text(GetDlgItem(hwnd, KEY_PATH))
                .trim()
                .trim_matches('"')
                .into(),
        )
    } else {
        Login::Password(Zeroizing::new(text(GetDlgItem(hwnd, 105))))
    }
}

impl Connection<'_> {
    unsafe fn read(&self, hwnd: HWND, controls: &[HWND]) -> io::Result<Profile> {
        let port = read_port(controls[2])?;
        let platform = self.platform;
        let path = text(controls[4]);
        let path = if path.is_empty() {
            platform.defaults().1.into()
        } else if platform == Platform::Windows {
            remote::windows_path(&path)
        } else {
            path
        };
        let mut p = Profile::new(
            text(controls[0]).trim().into(),
            text(controls[1]).trim().into(),
            port,
            text(controls[3]).trim().into(),
            path,
            read_login(hwnd),
            self.previous,
        )?;
        p.platform = platform;
        if checked(hwnd, jumps::ENABLE) {
            if self.jumps.is_empty() {
                return Err(io::Error::other("请添加至少一台 SSH 跳板，或取消勾选。"));
            }
            p.jumps.clone_from(&self.jumps);
        }
        Ok(p)
    }

    unsafe fn status(&self, hwnd: HWND, message: &str, color: u32) {
        let status = GetDlgItem(hwnd, STATUS);
        SetWindowLongPtrW(status, GWLP_USERDATA, color as isize);
        label(status, message);
        ShowWindow(
            GetDlgItem(hwnd, DETAILS as i32),
            if self.failure.is_some() {
                SW_SHOW
            } else {
                SW_HIDE
            },
        );
    }

    unsafe fn hint(&self, hwnd: HWND) {
        let enabled = checked(hwnd, jumps::ENABLE);
        let hint = match (enabled, self.jumps.len()) {
            (false, 0) => String::new(),
            (false, _) => "保存后将移除跳板配置。".into(),
            (true, 0) => "请按连接顺序添加跳板。".into(),
            (true, count) => format!("共 {count} 跳，按列表顺序连接。"),
        };
        self.status(hwnd, &hint, MUTED);
    }

    unsafe fn reset(&mut self, hwnd: HWND) {
        self.pending = None;
        self.failure = None;
        KillTimer(hwnd, TEST);
        EnableWindow(GetDlgItem(hwnd, TEST as i32), 1);
        self.hint(hwnd);
    }

    unsafe fn test(&mut self, hwnd: HWND, controls: &[HWND]) -> io::Result<()> {
        let profile = self.read(hwnd, controls)?;
        let base = self.base.to_owned();
        let (tx, rx) = mpsc::channel();
        // No window handles cross threads. Editing or closing drops the receiver.
        thread::Builder::new().spawn(move || {
            let _ = tx.send(remote::probe(&profile, &base).map_err(|e| e.to_string()));
        })?;
        self.pending = Some(rx);
        self.failure = None;
        EnableWindow(GetDlgItem(hwnd, TEST as i32), 0);
        self.status(hwnd, "正在测试连接…", MUTED);
        SetTimer(hwnd, TEST, 100, None);
        Ok(())
    }

    unsafe fn poll(&mut self, hwnd: HWND) {
        let Some(rx) = &self.pending else { return };
        let result = match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Err(_) => Err("测试已中断。".to_string()),
            Ok(result) => result,
        };
        self.reset(hwnd);
        match result {
            Ok(()) => self.status(hwnd, "测试成功，远程目录可用。", STATUS_TEXT_SUCCESS),
            Err(e) => {
                self.failure = Some(e);
                self.status(hwnd, "测试失败，仍可保存此连接。", FAILURE);
            }
        }
    }
}

pub unsafe fn name(owner: HWND, title: &str, value: &str) -> Option<String> {
    let result = std::cell::RefCell::new(None);
    form(
        owner,
        title,
        vec![("名称", value.to_owned(), Field::Text)],
        None,
        None,
        &|_, controls, _| {
            let name = text(controls[0]);
            crate::remote::require_leaf(&name)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
            result.replace(Some(name));
            Ok(())
        },
    );
    result.into_inner()
}

pub unsafe fn conflict(owner: HWND, name: &str, overwrite: bool) -> remote::Command {
    use crate::transfer::CollisionChoice;
    match collision(owner, name, overwrite, false, false) {
        CollisionChoice::Rename(new_name) => remote::Command::ResolveEdit(Some(new_name)),
        CollisionChoice::Overwrite => remote::Command::ResolveEdit(None),
        CollisionChoice::Cancel => remote::Command::KeepEdit,
    }
}

pub unsafe fn collision(
    owner: HWND,
    name: &str,
    overwrite: bool,
    upload: bool,
    directory: bool,
) -> crate::transfer::CollisionChoice {
    use crate::transfer::CollisionChoice;
    let result = std::cell::RefCell::new(None);
    let choice = form(
        owner,
        if upload {
            "上传目标已存在"
        } else {
            "远端文件已更改"
        },
        vec![(
            if upload {
                "上传名称"
            } else {
                "另存名称"
            },
            remote::copy_name(name, directory, 1),
            Field::Text,
        )],
        None,
        Some(Conflict {
            name,
            overwrite,
            upload,
        }),
        &|_, controls, _| {
            let new_name = text(controls[0]);
            remote::require_leaf(&new_name).map_err(io::Error::other)?;
            if new_name == name {
                return Err(io::Error::other("请输入与原文件不同的名称。"));
            }
            result.replace(Some(new_name));
            Ok(())
        },
    );
    match choice {
        ACCEPT => CollisionChoice::Rename(result.into_inner().unwrap()),
        OVERWRITE => CollisionChoice::Overwrite,
        _ => CollisionChoice::Cancel,
    }
}

unsafe fn form(
    owner: HWND,
    title: &str,
    fields: Vec<Input<'_>>,
    connection: Option<Connection<'_>>,
    conflict: Option<Conflict<'_>>,
    validate: &Validate<'_>,
) -> usize {
    let mut form = Form {
        fields,
        edits: Vec::new(),
        validate,
        connection,
        conflict,
        choice: CANCEL,
        font: null_mut(),
        brush: CreateSolidBrush(CANVAS),
    };
    let s = |n| scale(owner, n);
    let width = s(510 + form.auth_margin());
    let height = s(form.height());
    let mut owner_rect = RECT::default();
    GetWindowRect(owner, &mut owner_rect);
    let hwnd = CreateWindowExW(
        WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT,
        wide(CLASS).as_ptr(),
        wide(title).as_ptr(),
        WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
        (owner_rect.left + owner_rect.right - width) / 2,
        (owner_rect.top + owner_rect.bottom - height) / 2,
        width,
        height,
        owner,
        null_mut(),
        instance(),
        (&mut form as *mut Form<'_>).cast(),
    );
    if !hwnd.is_null() {
        EnableWindow(owner, 0);
        ShowWindow(hwnd, SW_SHOW);
        if let Some(first) = form.edits.first() {
            SetFocus(*first);
            SendMessageW(*first, EM_SETSEL, 0, -1);
        }
        let mut message = MSG::default();
        while IsWindow(hwnd) != 0 {
            match GetMessageW(&mut message, null_mut(), 0, 0) {
                -1 => break,
                0 => {
                    PostQuitMessage(message.wParam as i32);
                    break;
                }
                _ if message.message == WM_KEYDOWN
                    && message.wParam == VK_ESCAPE as usize
                    && (message.hwnd == hwnd || IsChild(hwnd, message.hwnd) != 0) =>
                {
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
                _ if message.message == WM_KEYDOWN
                    && message.wParam == VK_RETURN as usize
                    && form.edits.contains(&message.hwnd) =>
                {
                    PostMessageW(hwnd, WM_COMMAND, ACCEPT, 0);
                }
                _ => {
                    if IsDialogMessageW(hwnd, &message) == 0 {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
            }
        }
        EnableWindow(owner, 1);
        if IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }
        SetActiveWindow(owner);
    } else {
        error(owner, &io::Error::last_os_error().to_string());
    }
    for &edit in &form.edits {
        if IsWindow(edit) != 0 {
            label(edit, "");
        }
    }
    DeleteObject(form.font);
    DeleteObject(form.brush);
    form.choice
}

unsafe fn checked(hwnd: HWND, id: usize) -> bool {
    SendMessageW(GetDlgItem(hwnd, id as i32), BM_GETCHECK, 0, 0) == 1
}

impl Form<'_> {
    fn auth_margin(&self) -> i32 {
        if self
            .fields
            .iter()
            .any(|(_, _, f)| matches!(f, Field::KeyFile))
        {
            14
        } else {
            0
        }
    }

    fn rows(&self) -> i32 {
        // Password and key share one row. Advanced controls are only laid out when open.
        let fields = self
            .fields
            .iter()
            .filter(|(_, _, field)| !matches!(field, Field::KeyFile))
            .count() as i32;
        fields
            + self
                .connection
                .as_ref()
                .map_or(0, |c| 2 + if c.expanded { jumps::ROWS } else { 0 })
    }

    fn height(&self) -> i32 {
        112 + i32::from(self.conflict.is_some()) * 74 + ROW * self.rows()
    }
}

unsafe fn expand(hwnd: HWND, form: &mut Form<'_>) {
    let Some(connection) = &mut form.connection else {
        return;
    };
    connection.expanded = !connection.expanded;
    let expanded = connection.expanded;
    let s = |n| scale(hwnd, n);
    let mut bounds = RECT::default();
    GetWindowRect(hwnd, &mut bounds);
    let height = s(form.height());
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let mut top = bounds.top;
    if GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info) != 0 {
        top = top.min(info.rcWork.bottom - height).max(info.rcWork.top);
    }
    SendMessageW(hwnd, WM_SETREDRAW, 0, 0);
    SetWindowPos(
        hwnd,
        null_mut(),
        bounds.left,
        top,
        bounds.right - bounds.left,
        height,
        SWP_NOZORDER | SWP_NOACTIVATE,
    );
    label(
        GetDlgItem(hwnd, ADVANCED as i32),
        if expanded {
            "高级设置  ▴"
        } else {
            "高级设置  ▾"
        },
    );
    jumps::show(hwnd, expanded);
    for (id, x) in [
        (TEST, 18),
        (ACCEPT, 274 + form.auth_margin()),
        (CANCEL, 378 + form.auth_margin()),
    ] {
        MoveWindow(
            GetDlgItem(hwnd, id as i32),
            s(x),
            s(24 + ROW * form.rows()),
            s(92),
            s(33),
            0,
        );
    }
    SendMessageW(hwnd, WM_SETREDRAW, 1, 0);
    RedrawWindow(
        hwnd,
        null_mut(),
        null_mut(),
        RDW_ERASE | RDW_FRAME | RDW_INVALIDATE | RDW_ALLCHILDREN,
    );
}

unsafe fn update_login(hwnd: HWND) {
    let key = checked(hwnd, USE_KEY);
    mask_password(hwnd, true);
    for (id, show) in [
        (105, !key),
        (REVEAL as i32, !key),
        (KEY_PATH, key),
        (BROWSE_KEY as i32, key),
    ] {
        ShowWindow(GetDlgItem(hwnd, id), if show { SW_SHOW } else { SW_HIDE });
    }
}

unsafe fn mask_password(hwnd: HWND, masked: bool) {
    let edit = GetDlgItem(hwnd, 105);
    SendMessageW(
        edit,
        EM_SETPASSWORDCHAR,
        if masked { '●' as usize } else { 0 },
        0,
    );
    invalidate(edit);
    label(
        GetDlgItem(hwnd, REVEAL as i32),
        if masked { "显示" } else { "隐藏" },
    );
}

unsafe fn auth_options(hwnd: HWND, font: HFONT, y: i32, key: bool) {
    let s = |n| scale(hwnd, n);
    for (id, title, x, width, active) in [
        (PASSWORD, "密码", 18, 59, !key),
        (USE_KEY, "私钥文件", 79, 84, key),
    ] {
        let style = WS_VISIBLE
            | BS_AUTORADIOBUTTON as u32
            | if id == PASSWORD { WS_GROUP } else { 0 }
            | if active { WS_TABSTOP } else { 0 };
        let radio = child(hwnd, "BUTTON", title, style, 0, id as u16);
        set_font(radio, font);
        MoveWindow(radio, s(x), s(y), s(width), s(30), 0);
        SendMessageW(radio, BM_SETCHECK, active as usize, 0);
    }
}

unsafe extern "system" fn dialog_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let create = &*(lp as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
    }
    let data = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Form<'_>;
    if !data.is_null() {
        match msg {
            WM_CREATE => {
                let form = &mut *data;
                configure(hwnd);
                form.font = font(hwnd, 16, FW_NORMAL as i32);
                let s = |n| scale(hwnd, n);
                let mut y = 18;
                let margin = form.auth_margin();
                if let Some(Conflict {
                    name,
                    upload,
                    overwrite,
                }) = form.conflict
                {
                    let file = child(hwnd, "STATIC", name, WS_VISIBLE | 0x4080, 0, 0);
                    let hint = child(
                        hwnd,
                        "STATIC",
                        match (upload, overwrite) {
                            (true, true) => "可修改上传名称以保留两个文件，或覆盖远端文件。",
                            (true, false) => "已有同名项目，请修改上传名称以保留原项目。",
                            _ => "自动回传已暂停。另存为会在远端同一目录创建副本。",
                        },
                        WS_VISIBLE,
                        0,
                        0,
                    );
                    for (index, control) in [file, hint].into_iter().enumerate() {
                        set_font(control, form.font);
                        MoveWindow(control, s(18), s(y + 29 * index as i32), s(460), s(26), 0);
                    }
                    y += 74;
                }
                if let Some(platform) = form.connection.as_ref().map(|c| c.platform) {
                    let caption = child(hwnd, "STATIC", "主机系统", WS_VISIBLE | 0x0200, 0, 0);
                    set_font(caption, form.font);
                    MoveWindow(caption, s(18), s(y), s(138), s(30), 0);
                    let combo = child(
                        hwnd,
                        "COMBOBOX",
                        "",
                        WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWNLIST as u32 | CBS_HASSTRINGS as u32,
                        0,
                        PLATFORM as u16,
                    );
                    set_font(combo, form.font);
                    MoveWindow(combo, s(164 + margin), s(y), s(306), s(110), 0);
                    for name in ["Linux", "Windows"] {
                        SendMessageW(combo, CB_ADDSTRING, 0, wide(name).as_ptr() as isize);
                    }
                    SendMessageW(
                        combo,
                        CB_SETCURSEL,
                        usize::from(platform == Platform::Windows),
                        0,
                    );
                    y += 42;
                }
                for (i, (title, value, field)) in form.fields.iter().enumerate() {
                    let mut style = WS_TABSTOP | ES_AUTOHSCROLL as u32;
                    match *field {
                        Field::Text => {
                            let name = child(hwnd, "STATIC", title, WS_VISIBLE | 0x0200, 0, 0);
                            set_font(name, form.font);
                            MoveWindow(name, s(18), s(y), s(138), s(30), 0);
                            style |= WS_VISIBLE;
                        }
                        Field::Password { key, .. } => {
                            auth_options(hwnd, form.font, y, key);
                            style |= WS_GROUP | ES_PASSWORD as u32;
                        }
                        Field::KeyFile => {}
                    }
                    let edit = child(
                        hwnd,
                        "EDIT",
                        value,
                        style,
                        WS_EX_CLIENTEDGE,
                        match field {
                            Field::Password { .. } => 105,
                            Field::KeyFile => KEY_PATH as u16,
                            Field::Text => (100 + i) as u16,
                        },
                    );
                    SendMessageW(edit, EM_SETLIMITTEXT, 4096, 0);
                    set_font(edit, form.font);
                    let width = if matches!(field, Field::KeyFile | Field::Password { .. }) {
                        232
                    } else {
                        306
                    };
                    MoveWindow(edit, s(164 + margin), s(y), s(width), s(30), 0);
                    form.edits.push(edit);
                    if let Field::Password { saved, .. } = field {
                        let reveal = child(hwnd, "BUTTON", "显示", WS_TABSTOP, 0, REVEAL as u16);
                        set_font(reveal, form.font);
                        MoveWindow(reveal, s(406 + margin), s(y), s(64), s(30), 0);
                        if saved.is_some() {
                            SendMessageW(
                                edit,
                                EM_SETCUEBANNER,
                                1,
                                wide("留空保留已保存的密码").as_ptr() as isize,
                            );
                        }
                        continue;
                    }
                    if matches!(field, Field::KeyFile) {
                        let path = remote::default_key()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default();
                        let dc = GetDC(edit);
                        let old = SelectObject(dc, form.font);
                        let mut extent = SIZE::default();
                        let units = wide(&path);
                        GetTextExtentPoint32W(
                            dc,
                            units.as_ptr(),
                            units.len() as i32 - 1,
                            &mut extent,
                        );
                        SelectObject(dc, old);
                        ReleaseDC(edit, dc);
                        let hint = if path.is_empty() || extent.cx > s(width - 8) {
                            let leaf = Path::new(&path)
                                .file_name()
                                .and_then(|name| name.to_str())
                                .unwrap_or("id_rsa");
                            format!(r"~\.ssh\{leaf}")
                        } else {
                            path
                        };
                        SendMessageW(edit, EM_SETCUEBANNER, 1, wide(&hint).as_ptr() as isize);
                        let browse = child(
                            hwnd,
                            "BUTTON",
                            "浏览…",
                            WS_VISIBLE | WS_TABSTOP,
                            0,
                            BROWSE_KEY as u16,
                        );
                        set_font(browse, form.font);
                        MoveWindow(browse, s(406 + margin), s(y), s(64), s(30), 0);
                        update_login(hwnd);
                    }
                    y += ROW;
                }
                if let Some(connection) = &form.connection {
                    let advanced = child(
                        hwnd,
                        "BUTTON",
                        "高级设置  ▾",
                        WS_VISIBLE | WS_TABSTOP,
                        0,
                        ADVANCED as u16,
                    );
                    set_font(advanced, form.font);
                    MoveWindow(advanced, s(18), s(y), s(116), s(30), 0);
                    jumps::create(hwnd, form.font, 164 + margin, y + ROW, &connection.jumps);
                    jumps::show(hwnd, false);
                    let status = child(hwnd, "STATIC", "", WS_VISIBLE | 0x0200, 0, STATUS as u16);
                    set_font(status, form.font);
                    MoveWindow(status, s(164 + margin), s(y), s(238), s(30), 0);
                    let details = child(hwnd, "BUTTON", "详情", WS_TABSTOP, 0, DETAILS as u16);
                    set_font(details, form.font);
                    MoveWindow(details, s(406 + margin), s(y), s(64), s(30), 0);
                    connection.hint(hwnd);
                    y += 42;
                }
                let y = s(y + 6);
                let mut buttons = if let Some(Conflict {
                    overwrite, upload, ..
                }) = form.conflict
                {
                    let mut buttons = vec![
                        (
                            ACCEPT,
                            274,
                            if upload { "重命名" } else { "另存为" },
                            BS_OWNERDRAW,
                        ),
                        (
                            CANCEL,
                            378,
                            if upload { "取消" } else { "保留本地" },
                            BS_OWNERDRAW,
                        ),
                    ];
                    if overwrite {
                        buttons.push((OVERWRITE, 18, "覆盖远端", BS_OWNERDRAW));
                    }
                    buttons
                } else {
                    vec![
                        (ACCEPT, 274 + margin, "保存", BS_DEFPUSHBUTTON),
                        (CANCEL, 378 + margin, "取消", BS_PUSHBUTTON),
                    ]
                };
                if form.connection.is_some() {
                    buttons.insert(0, (TEST, 18, "连通测试", BS_PUSHBUTTON));
                }
                for (id, x, title, style) in buttons {
                    let button = child(
                        hwnd,
                        "BUTTON",
                        title,
                        WS_VISIBLE | WS_TABSTOP | style as u32,
                        0,
                        id as u16,
                    );
                    set_font(button, form.font);
                    MoveWindow(button, s(x), y, s(92), s(33), 0);
                }
                return 0;
            }
            WM_DRAWITEM if lp != 0 && (*data).conflict.is_some() => {
                let item = &*(lp as *const DRAWITEMSTRUCT);
                draw_button(item, item.CtlID as usize == ACCEPT);
                return 1;
            }
            WM_COMMAND
                if wp & 0xffff == OVERWRITE && (*data).conflict.is_some_and(|c| c.overwrite) =>
            {
                (*data).choice = OVERWRITE;
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
                return 0;
            }
            WM_COMMAND if wp == ADVANCED => {
                expand(hwnd, &mut *data);
                return 0;
            }
            WM_COMMAND if jumps::handles(wp) => {
                jumps::command(hwnd, data, wp);
                return 0;
            }
            WM_COMMAND if wp == TEST => {
                if let Some(connection) = &mut (*data).connection
                    && connection.pending.is_none()
                    && let Err(e) = connection.test(hwnd, &(*data).edits)
                {
                    error(hwnd, &e.to_string());
                }
                return 0;
            }
            WM_COMMAND if wp == DETAILS => {
                if let Some(message) = (*data).connection.as_ref().and_then(|c| c.failure.clone()) {
                    error(hwnd, &message);
                }
                return 0;
            }
            WM_TIMER if wp == TEST => {
                if let Some(connection) = &mut (*data).connection {
                    connection.poll(hwnd);
                }
                return 0;
            }
            WM_COMMAND if wp >> 16 == EN_CHANGE as usize || matches!(wp, USE_KEY | PASSWORD) => {
                if !GetDlgItem(hwnd, STATUS).is_null()
                    && let Some(connection) = &mut (*data).connection
                {
                    connection.reset(hwnd);
                }
                if matches!(wp, USE_KEY | PASSWORD) {
                    update_login(hwnd);
                }
                return 0;
            }
            WM_COMMAND if wp == REVEAL && !checked(hwnd, USE_KEY) => {
                let edit = GetDlgItem(hwnd, 105);
                let reveal = SendMessageW(edit, EM_GETPASSWORDCHAR, 0, 0) != 0;
                if reveal
                    && GetWindowTextLengthW(edit) == 0
                    && let Some(previous) = (*data).fields.iter().find_map(|(_, _, f)| match f {
                        Field::Password { saved, .. } => *saved,
                        _ => None,
                    })
                {
                    match previous.password() {
                        Ok(password) => {
                            let value = Zeroizing::new(wide(&password));
                            SetWindowTextW(edit, value.as_ptr());
                            SendMessageW(edit, EM_EMPTYUNDOBUFFER, 0, 0);
                        }
                        Err(e) => {
                            error(hwnd, &format!("无法读取保存的密码：{e}"));
                            return 0;
                        }
                    }
                }
                mask_password(hwnd, !reveal);
                return 0;
            }
            WM_COMMAND if wp == BROWSE_KEY => {
                if let Some(path) = choose_file(hwnd, "选择 SSH 私钥文件") {
                    label(GetDlgItem(hwnd, KEY_PATH), &path.to_string_lossy());
                }
                return 0;
            }
            WM_COMMAND if wp & 0xffff == PLATFORM && wp >> 16 == CBN_SELCHANGE as usize => {
                let form = &mut *data;
                let platform = if SendMessageW(lp as HWND, CB_GETCURSEL, 0, 0) == 1 {
                    Platform::Windows
                } else {
                    Platform::Linux
                };
                if let Some(connection) = &mut form.connection {
                    connection.reset(hwnd);
                    let previous = std::mem::replace(&mut connection.platform, platform);
                    let (old_user, old_path) = previous.defaults();
                    let (user, path) = platform.defaults();
                    if text(form.edits[3]) == old_user {
                        label(form.edits[3], user);
                    }
                    if text(form.edits[4]) == old_path {
                        label(form.edits[4], path);
                    }
                }
                return 0;
            }
            WM_COMMAND if wp & 0xffff == ACCEPT => {
                match ((*data).validate)(hwnd, &(*data).edits, (*data).connection.as_ref()) {
                    Ok(()) => {
                        (*data).choice = ACCEPT;
                        PostMessageW(hwnd, WM_CLOSE, 0, 0);
                    }
                    Err(e) => error(hwnd, &e.to_string()),
                }
                return 0;
            }
            WM_COMMAND if wp & 0xffff == CANCEL => {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
                return 0;
            }
            WM_CLOSE => {
                for (edit, field) in (*data).edits.iter().zip(&(*data).fields) {
                    if matches!(field.2, Field::Password { .. }) {
                        label(*edit, "");
                        SendMessageW(*edit, EM_EMPTYUNDOBUFFER, 0, 0);
                    }
                }
                DestroyWindow(hwnd);
                return 0;
            }
            WM_ERASEBKGND => {
                let mut rect = RECT::default();
                GetClientRect(hwnd, &mut rect);
                FillRect(wp as HDC, &rect, (*data).brush);
                return 1;
            }
            WM_CTLCOLORSTATIC => {
                let color = if GetDlgCtrlID(lp as HWND) == STATUS {
                    GetWindowLongPtrW(lp as HWND, GWLP_USERDATA) as u32
                } else {
                    MUTED
                };
                SetTextColor(wp as HDC, color);
                SetBkColor(wp as HDC, CANVAS);
                return (*data).brush as isize;
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}
