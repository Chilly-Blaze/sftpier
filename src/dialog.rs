#![allow(unsafe_op_in_unsafe_fn)]

use crate::{
    config::{Login, Platform, Profile},
    remote,
    win::*,
};
use std::{io, path::Path, ptr::null_mut, sync::mpsc, thread};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{
        Controls::{
            DRAWITEMSTRUCT, EM_EMPTYUNDOBUFFER, EM_SETCUEBANNER, EM_SETLIMITTEXT, EM_SETSEL,
        },
        Input::KeyboardAndMouse::*,
        WindowsAndMessaging::*,
    },
};
use zeroize::Zeroizing;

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
const CLASS: &str = "SftPier.Form";

struct Connection<'a> {
    base: &'a Path,
    pending: Option<mpsc::Receiver<Result<(), String>>>,
    failure: Option<String>,
    platform: Platform,
    previous: Option<&'a Profile>,
}

type Validate<'a> = dyn Fn(HWND, &[HWND], Option<&Connection<'_>>) -> io::Result<()> + 'a;

struct Form<'a> {
    fields: Vec<(&'a str, String, bool)>,
    edits: Vec<HWND>,
    validate: &'a Validate<'a>,
    connection: Option<Connection<'a>>,
    conflict: Option<(&'a str, bool)>,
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
    let value = |f: fn(&Profile) -> &str| previous.map(f).unwrap_or_default().to_string();
    let fields = vec![
        ("名称", value(|p| &p.name), false),
        ("主机 / IP", value(|p| &p.host), false),
        (
            "端口",
            previous.map(|p| p.port).unwrap_or(22).to_string(),
            false,
        ),
        ("用户名", previous.map_or(user, |p| &p.user).into(), false),
        ("远程路径", previous.map_or(path, |p| &p.path).into(), false),
        (
            if previous.is_some_and(|p| p.key_file.is_none()) {
                "密码（留空保留）"
            } else {
                "密码"
            },
            String::new(),
            true,
        ),
        (
            "私钥文件",
            previous
                .and_then(|p| p.key_file.as_ref())
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            false,
        ),
    ];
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

impl Connection<'_> {
    unsafe fn read(&self, hwnd: HWND, controls: &[HWND]) -> io::Result<Profile> {
        let port = text(controls[2]).trim().parse().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "端口必须介于 1 和 65535 之间。",
            )
        })?;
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
            if checked(hwnd, USE_KEY) {
                Login::Key(text(controls[6]).trim().into())
            } else {
                Login::Password(Zeroizing::new(text(controls[5])))
            },
            self.previous,
        )?;
        p.platform = platform;
        Ok(p)
    }

    unsafe fn status(&mut self, hwnd: HWND, message: &str, color: u32) {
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

    unsafe fn reset(&mut self, hwnd: HWND) {
        self.pending = None;
        self.failure = None;
        KillTimer(hwnd, TEST);
        EnableWindow(GetDlgItem(hwnd, TEST as i32), 1);
        self.status(hwnd, "", MUTED);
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
        self.status(hwnd, "正在测试 SSH 登录和远程路径…", MUTED);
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
            Ok(()) => self.status(
                hwnd,
                "测试成功，已登录并打开远程目录。",
                STATUS_TEXT_SUCCESS,
            ),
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
        vec![("名称", value.to_owned(), false)],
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
    let result = std::cell::RefCell::new(None);
    let choice = form(
        owner,
        "远端文件已更改",
        vec![("另存名称", remote::copy_name(name, false, 1), false)],
        None,
        Some((name, overwrite)),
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
        ACCEPT => remote::Command::ResolveEdit(result.into_inner()),
        OVERWRITE => remote::Command::ResolveEdit(None),
        _ => remote::Command::KeepEdit,
    }
}

unsafe fn form(
    owner: HWND,
    title: &str,
    fields: Vec<(&str, String, bool)>,
    connection: Option<Connection<'_>>,
    conflict: Option<(&str, bool)>,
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
    let width = s(510);
    let height = s(112
        + i32::from(conflict.is_some()) * 74
        + 42 * (form.fields.len() as i32 + 2 * i32::from(form.connection.is_some())));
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

unsafe fn update_login(hwnd: HWND) {
    let key = checked(hwnd, USE_KEY);
    EnableWindow(GetDlgItem(hwnd, 105), (!key).into());
    EnableWindow(GetDlgItem(hwnd, KEY_PATH), key.into());
    EnableWindow(GetDlgItem(hwnd, BROWSE_KEY as i32), key.into());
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
                if let Some((name, _)) = form.conflict {
                    let file = child(hwnd, "STATIC", name, WS_VISIBLE | 0x4080, 0, 0);
                    let hint = child(
                        hwnd,
                        "STATIC",
                        "自动回传已暂停。另存为会在远端同一目录创建副本。",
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
                    MoveWindow(combo, s(164), s(y), s(306), s(110), 0);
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
                for (i, (title, value, password)) in form.fields.iter().enumerate() {
                    let name = child(hwnd, "STATIC", title, WS_VISIBLE | 0x0200, 0, 0);
                    set_font(name, form.font);
                    MoveWindow(name, s(18), s(y), s(138), s(30), 0);
                    let mut style = WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32;
                    if *password {
                        style |= ES_PASSWORD as u32;
                    }
                    let edit = child(
                        hwnd,
                        "EDIT",
                        value,
                        style,
                        WS_EX_CLIENTEDGE,
                        (100 + i) as u16,
                    );
                    SendMessageW(edit, EM_SETLIMITTEXT, 4096, 0);
                    set_font(edit, form.font);
                    let width = match i {
                        5 => 166,
                        6 => 232,
                        _ => 306,
                    };
                    MoveWindow(edit, s(164), s(y), s(width), s(30), 0);
                    if i == 5 {
                        let check = child(
                            hwnd,
                            "BUTTON",
                            "使用 SSH Key",
                            WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX as u32,
                            0,
                            USE_KEY as u16,
                        );
                        set_font(check, form.font);
                        MoveWindow(check, s(344), s(y), s(126), s(30), 0);
                        let key = form
                            .connection
                            .as_ref()
                            .and_then(|c| c.previous)
                            .is_some_and(|p| p.key_file.is_some());
                        SendMessageW(check, BM_SETCHECK, key as usize, 0);
                    } else if i == 6 {
                        SendMessageW(
                            edit,
                            EM_SETCUEBANNER,
                            1,
                            wide("留空使用代理或默认密钥").as_ptr() as isize,
                        );
                        let browse = child(
                            hwnd,
                            "BUTTON",
                            "浏览…",
                            WS_VISIBLE | WS_TABSTOP,
                            0,
                            BROWSE_KEY as u16,
                        );
                        set_font(browse, form.font);
                        MoveWindow(browse, s(406), s(y), s(64), s(30), 0);
                        update_login(hwnd);
                    }
                    form.edits.push(edit);
                    y += 42;
                }
                if form.connection.is_some() {
                    let status = child(hwnd, "STATIC", "", WS_VISIBLE | 0x0200, 0, STATUS as u16);
                    set_font(status, form.font);
                    MoveWindow(status, s(18), s(y), s(365), s(30), 0);
                    let details = child(hwnd, "BUTTON", "详情", WS_TABSTOP, 0, DETAILS as u16);
                    set_font(details, form.font);
                    MoveWindow(details, s(406), s(y), s(64), s(30), 0);
                    y += 42;
                }
                let y = s(y + 6);
                let mut buttons = if let Some((_, overwrite)) = form.conflict {
                    let mut buttons = vec![
                        (ACCEPT, 274, "另存为", BS_OWNERDRAW),
                        (CANCEL, 378, "保留本地", BS_OWNERDRAW),
                    ];
                    if overwrite {
                        buttons.push((OVERWRITE, 18, "覆盖远端", BS_OWNERDRAW));
                    }
                    buttons
                } else {
                    vec![
                        (ACCEPT, 274, "保存", BS_DEFPUSHBUTTON),
                        (CANCEL, 378, "取消", BS_PUSHBUTTON),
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
                if wp & 0xffff == OVERWRITE && matches!((*data).conflict, Some((_, true))) =>
            {
                (*data).choice = OVERWRITE;
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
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
            WM_COMMAND if wp >> 16 == EN_CHANGE as usize || wp == USE_KEY => {
                if let Some(connection) = &mut (*data).connection
                    && !GetDlgItem(hwnd, STATUS).is_null()
                {
                    connection.reset(hwnd);
                }
                if wp == USE_KEY {
                    update_login(hwnd);
                }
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
                    if field.2 {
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
