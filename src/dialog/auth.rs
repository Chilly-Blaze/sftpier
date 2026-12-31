//! One mutually exclusive login row shared by targets and jump hosts.
use super::layout::{Panel, checked};
use crate::{
    config::{Endpoint, Login},
    remote,
    win::*,
};
use std::{io, path::Path};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{
        Controls::{
            EM_EMPTYUNDOBUFFER, EM_GETPASSWORDCHAR, EM_SCROLLCARET, EM_SETCUEBANNER,
            EM_SETPASSWORDCHAR, EM_SETSEL,
        },
        Input::KeyboardAndMouse::GetFocus,
        WindowsAndMessaging::*,
    },
};
use zeroize::Zeroizing;

const PASSWORD: usize = 17;
const USE_KEY: usize = 5;
const BROWSE_KEY: usize = 6;
const REVEAL: usize = 19;
const PASSWORD_TEXT: i32 = 105;
const KEY_PATH: i32 = 106;
const WIDTH: i32 = 232;

pub(super) unsafe fn create(panel: &Panel, y: i32, previous: Option<&Endpoint>) {
    let hwnd = panel.hwnd;
    let key = previous.and_then(|item| item.key_file.as_ref());
    for (id, title, x, width, active) in [
        (PASSWORD, "密码", 18, 59, key.is_none()),
        (USE_KEY, "私钥文件", 79, 84, key.is_some()),
    ] {
        let style = WS_VISIBLE
            | BS_AUTORADIOBUTTON as u32
            | if id == PASSWORD { WS_GROUP } else { 0 }
            | if active { WS_TABSTOP } else { 0 };
        let radio = panel.control(id, "BUTTON", title, style, [x, y, width, 30]);
        SendMessageW(radio, BM_SETCHECK, active as usize, 0);
    }
    let action = [406 + panel.layout.margin, y, 64, 30];
    let password = panel.edit(
        PASSWORD_TEXT as u16,
        y,
        WIDTH,
        "",
        WS_GROUP | ES_PASSWORD as u32,
    );
    panel.button(REVEAL, "显示", action);
    if previous.is_some() && key.is_none() {
        SendMessageW(
            password,
            EM_SETCUEBANNER,
            1,
            wide("留空保留已保存的密码").as_ptr() as isize,
        );
    }
    let value = key.map(|p| p.display().to_string()).unwrap_or_default();
    let path = panel.edit(KEY_PATH as u16, y, WIDTH, &value, 0);
    let hint = default_hint(path, panel.font);
    SendMessageW(path, EM_SETCUEBANNER, 1, wide(&hint).as_ptr() as isize);
    panel.button(BROWSE_KEY, "浏览…", action);
    update_login(hwnd);
    show_filename(hwnd);
}

// Keep the filename visible after loading a saved key or using the picker.
// A focused edit retains its caret when the user changes the middle of a path.
unsafe fn show_filename(hwnd: HWND) {
    let edit = GetDlgItem(hwnd, KEY_PATH);
    if edit != GetFocus() {
        let end = GetWindowTextLengthW(edit);
        SendMessageW(edit, EM_SETSEL, end as usize, end as isize);
        SendMessageW(edit, EM_SCROLLCARET, 0, 0);
    }
}

unsafe fn default_hint(edit: HWND, font: HFONT) -> String {
    let path = remote::default_key()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let dc = GetDC(edit);
    let old = SelectObject(dc, font);
    let mut extent = SIZE::default();
    let units = wide(&path);
    GetTextExtentPoint32W(dc, units.as_ptr(), units.len() as i32 - 1, &mut extent);
    SelectObject(dc, old);
    ReleaseDC(edit, dc);
    if !path.is_empty() && extent.cx <= scale(edit, WIDTH - 8) {
        return path;
    }
    let leaf = Path::new(&path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("id_rsa");
    format!(r"~\.ssh\{leaf}")
}

pub(super) unsafe fn read(hwnd: HWND) -> Login {
    if checked(hwnd, USE_KEY) {
        Login::Key(
            text(GetDlgItem(hwnd, KEY_PATH))
                .trim()
                .trim_matches('"')
                .into(),
        )
    } else {
        Login::Password(Zeroizing::new(text(GetDlgItem(hwnd, PASSWORD_TEXT))))
    }
}

unsafe fn update_login(hwnd: HWND) {
    let key = checked(hwnd, USE_KEY);
    mask_password(hwnd, true);
    for (id, show) in [
        (PASSWORD_TEXT, !key),
        (REVEAL as i32, !key),
        (KEY_PATH, key),
        (BROWSE_KEY as i32, key),
    ] {
        ShowWindow(GetDlgItem(hwnd, id), if show { SW_SHOW } else { SW_HIDE });
    }
}

unsafe fn mask_password(hwnd: HWND, masked: bool) {
    let edit = GetDlgItem(hwnd, PASSWORD_TEXT);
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

unsafe fn toggle_password(hwnd: HWND, previous: Option<&Endpoint>) -> io::Result<()> {
    let edit = GetDlgItem(hwnd, PASSWORD_TEXT);
    let reveal = SendMessageW(edit, EM_GETPASSWORDCHAR, 0, 0) != 0;
    if reveal
        && GetWindowTextLengthW(edit) == 0
        && let Some(saved) = previous.filter(|p| p.key_file.is_none())
    {
        let password = saved
            .password()
            .map_err(|e| io::Error::other(format!("无法读取保存的密码：{e}")))?;
        let value = Zeroizing::new(wide(&password));
        SetWindowTextW(edit, value.as_ptr());
        SendMessageW(edit, EM_EMPTYUNDOBUFFER, 0, 0);
    }
    mask_password(hwnd, !reveal);
    Ok(())
}

/// Changes invalidate the last probe, a reveal of the same secret does not.
pub(super) unsafe fn changed(
    hwnd: HWND,
    wp: WPARAM,
    previous: Option<&Endpoint>,
) -> io::Result<bool> {
    match wp {
        USE_KEY | PASSWORD => update_login(hwnd),
        REVEAL if !checked(hwnd, USE_KEY) => {
            toggle_password(hwnd, previous)?;
            return Ok(false);
        }
        BROWSE_KEY => {
            let Some(path) = choose_file(hwnd, "选择 SSH 私钥文件") else {
                return Ok(false);
            };
            label(GetDlgItem(hwnd, KEY_PATH), &path.to_string_lossy());
            show_filename(hwnd);
        }
        _ if wp >> 16 == EN_CHANGE as usize => {
            if wp as u16 == KEY_PATH as u16 {
                show_filename(hwnd);
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

pub(super) unsafe fn clear(hwnd: HWND) {
    let edit = GetDlgItem(hwnd, PASSWORD_TEXT);
    label(edit, "");
    SendMessageW(edit, EM_EMPTYUNDOBUFFER, 0, 0);
}
