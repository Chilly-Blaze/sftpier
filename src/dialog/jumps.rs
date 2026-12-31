//! The ordered jump list owns its edits until the parent profile is saved.
use super::{
    endpoint,
    layout::{Panel, ROW, checked},
};
use crate::{
    config::Endpoint,
    win::{scale, wide},
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{Input::KeyboardAndMouse::EnableWindow, WindowsAndMessaging::*},
};

pub(super) const ROWS: i32 = 2;
pub(super) const ENABLE: usize = 10;
const LIST: i32 = 11;
const ADD: usize = 12;
const EDIT: usize = 13;
const REMOVE: usize = 14;
const UP: usize = 15;
const DOWN: usize = 16;

pub(super) unsafe fn show(hwnd: HWND, visible: bool) {
    for id in ENABLE..=DOWN {
        ShowWindow(
            GetDlgItem(hwnd, id as i32),
            if visible { SW_SHOW } else { SW_HIDE },
        );
    }
}

pub(super) unsafe fn create(panel: &Panel, y: i32, jumps: &[Endpoint]) {
    let hwnd = panel.hwnd;
    let x = panel.layout.input_x();
    let check = panel.control(
        ENABLE,
        "BUTTON",
        "SSH 跳板",
        WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        [18, y, 138, 30],
    );
    SendMessageW(check, BM_SETCHECK, usize::from(!jumps.is_empty()), 0);
    let list = panel.combo(LIST as usize, y, 240);
    SendMessageW(list, CB_SETDROPPEDWIDTH, scale(hwnd, 430) as usize, 0);
    for (i, (id, name)) in [
        (ADD, "添加"),
        (EDIT, "编辑"),
        (REMOVE, "移除"),
        (UP, "上移"),
        (DOWN, "下移"),
    ]
    .into_iter()
    .enumerate()
    {
        panel.button(id, name, [x + 63 * i as i32, y + ROW, 54, 30]);
    }
    refresh(hwnd, jumps, 0);
    show(hwnd, false);
}

unsafe fn refresh(hwnd: HWND, jumps: &[Endpoint], index: usize) {
    let list = GetDlgItem(hwnd, LIST);
    SendMessageW(list, CB_RESETCONTENT, 0, 0);
    for (i, hop) in jumps.iter().enumerate() {
        let name = format!("第 {} 跳   {}@{}:{}", i + 1, hop.user, hop.host, hop.port);
        SendMessageW(list, CB_ADDSTRING, 0, wide(&name).as_ptr() as isize);
    }
    SendMessageW(
        list,
        CB_SETCURSEL,
        index.min(jumps.len().saturating_sub(1)),
        0,
    );
    update(hwnd, jumps.len());
}

unsafe fn update(hwnd: HWND, len: usize) {
    let enabled = checked(hwnd, ENABLE);
    let list = GetDlgItem(hwnd, LIST);
    let i = SendMessageW(list, CB_GETCURSEL, 0, 0) as usize;
    EnableWindow(list, (enabled && len > 0).into());
    for (id, active) in [
        (ADD, true),
        (EDIT, i < len),
        (REMOVE, i < len),
        (UP, i < len && i > 0),
        (DOWN, i < len.saturating_sub(1)),
    ] {
        EnableWindow(GetDlgItem(hwnd, id as i32), (enabled && active).into());
    }
}

/// Return true only when the route or its enabled state actually changed.
pub(super) unsafe fn changed(hwnd: HWND, wp: usize, jumps: &mut Vec<Endpoint>) -> bool {
    if wp & 0xffff == LIST as usize && wp >> 16 == CBN_SELCHANGE as usize {
        update(hwnd, jumps.len());
        return false;
    }
    if !matches!(wp, ENABLE | ADD | EDIT | REMOVE | UP | DOWN) {
        return false;
    }
    let mut index = SendMessageW(GetDlgItem(hwnd, LIST), CB_GETCURSEL, 0, 0) as usize;
    match wp {
        ENABLE => {}
        ADD => {
            let Some(value) = endpoint::edit(hwnd, None) else {
                return false;
            };
            index = jumps.len();
            jumps.push(value);
        }
        _ if index >= jumps.len() => return false,
        EDIT => {
            let Some(value) = endpoint::edit(hwnd, Some(&jumps[index])) else {
                return false;
            };
            jumps[index] = value;
        }
        REMOVE => {
            jumps.remove(index);
        }
        UP if index > 0 => {
            jumps.swap(index, index - 1);
            index -= 1;
        }
        DOWN if index + 1 < jumps.len() => {
            jumps.swap(index, index + 1);
            index += 1;
        }
        _ => return false,
    }
    refresh(hwnd, jumps, index);
    true
}
