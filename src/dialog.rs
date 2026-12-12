#![allow(unsafe_op_in_unsafe_fn)]

use crate::{
    config::{Platform, Profile},
    remote,
    win::*,
};
use std::{io, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{
        Controls::{DRAWITEMSTRUCT, EM_EMPTYUNDOBUFFER, EM_SETLIMITTEXT, EM_SETSEL},
        Input::KeyboardAndMouse::*,
        WindowsAndMessaging::*,
    },
};
use zeroize::Zeroizing;

const ACCEPT: usize = 1;
const CANCEL: usize = 2;
const PLATFORM: usize = 3;
const OVERWRITE: usize = 4;
const CLASS: &str = "SftPier.Form";

type Validate<'a> = dyn Fn(&[HWND], Option<Platform>) -> io::Result<()> + 'a;

struct Form<'a> {
    fields: Vec<(&'a str, String, bool)>,
    edits: Vec<HWND>,
    validate: &'a Validate<'a>,
    platform: Option<Platform>,
    conflict: Option<(&'a str, bool)>,
    choice: usize,
    font: HFONT,
    brush: HBRUSH,
}

pub unsafe fn register_form() -> io::Result<()> {
    register(CLASS, Some(dialog_proc))
}

pub unsafe fn profile(owner: HWND, previous: Option<&Profile>) -> Option<Profile> {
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
            if previous.is_some() {
                "密码（留空保留）"
            } else {
                "密码"
            },
            String::new(),
            true,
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
        Some(platform),
        None,
        &|controls, platform| {
            let port = text(controls[2]).trim().parse().map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "端口必须介于 1 和 65535 之间。",
                )
            })?;
            let platform = platform.unwrap();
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
                Zeroizing::new(text(controls[5])),
                previous,
            )?;
            p.platform = platform;
            result.replace(Some(p));
            Ok(())
        },
    );
    result.into_inner()
}

pub unsafe fn name(owner: HWND, title: &str, value: &str) -> Option<String> {
    let result = std::cell::RefCell::new(None);
    form(
        owner,
        title,
        vec![("名称", value.to_owned(), false)],
        None,
        None,
        &|controls, _| {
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
        &|controls, _| {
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
    platform: Option<Platform>,
    conflict: Option<(&str, bool)>,
    validate: &Validate<'_>,
) -> usize {
    let mut form = Form {
        fields,
        edits: Vec::new(),
        validate,
        platform,
        conflict,
        choice: CANCEL,
        font: null_mut(),
        brush: CreateSolidBrush(CANVAS),
    };
    let s = |n| scale(owner, n);
    let width = s(510);
    let height = s(112
        + i32::from(conflict.is_some()) * 74
        + 42 * (form.fields.len() as i32 + i32::from(platform.is_some())));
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
                if let Some(platform) = form.platform {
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
                    MoveWindow(edit, s(164), s(y), s(306), s(30), 0);
                    form.edits.push(edit);
                    y += 42;
                }
                let y = s(y + 6);
                let buttons = if let Some((_, overwrite)) = form.conflict {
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
            WM_COMMAND if wp & 0xffff == PLATFORM && wp >> 16 == CBN_SELCHANGE as usize => {
                let form = &mut *data;
                let platform = if SendMessageW(lp as HWND, CB_GETCURSEL, 0, 0) == 1 {
                    Platform::Windows
                } else {
                    Platform::Linux
                };
                if let Some(previous) = form.platform.replace(platform) {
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
                match ((*data).validate)(&(*data).edits, (*data).platform) {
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
                SetTextColor(wp as HDC, MUTED);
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
