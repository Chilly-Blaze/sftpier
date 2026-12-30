use super::*;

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

unsafe fn edit(owner: HWND, previous: Option<&Endpoint>) -> Option<Endpoint> {
    let result = std::cell::RefCell::new(None);
    form(
        owner,
        if previous.is_some() {
            "编辑 SSH 跳板"
        } else {
            "添加 SSH 跳板"
        },
        endpoint_fields(previous, "root"),
        None,
        None,
        &|hwnd, controls, _| {
            let hop = Endpoint::new(
                text(controls[0]).trim().into(),
                read_port(controls[1])?,
                text(controls[2]).trim().into(),
                read_login(hwnd),
                previous,
            )?;
            result.replace(Some(hop));
            Ok(())
        },
    );
    result.into_inner()
}

pub(super) unsafe fn create(hwnd: HWND, font: HFONT, x: i32, y: i32, jumps: &[Endpoint]) {
    let s = |n| scale(hwnd, n);
    let check = child(
        hwnd,
        "BUTTON",
        "SSH 跳板",
        WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        0,
        ENABLE as u16,
    );
    set_font(check, font);
    MoveWindow(check, s(18), s(y), s(138), s(30), 0);
    SendMessageW(check, BM_SETCHECK, usize::from(!jumps.is_empty()), 0);
    let list = child(
        hwnd,
        "COMBOBOX",
        "",
        WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWNLIST as u32 | CBS_HASSTRINGS as u32,
        0,
        LIST as u16,
    );
    set_font(list, font);
    MoveWindow(list, s(x), s(y), s(306), s(240), 0);
    SendMessageW(list, CB_SETDROPPEDWIDTH, s(430) as usize, 0);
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
        let button = child(hwnd, "BUTTON", name, WS_VISIBLE | WS_TABSTOP, 0, id as u16);
        set_font(button, font);
        MoveWindow(button, s(x + 63 * i as i32), s(y + 42), s(54), s(30), 0);
    }
    refresh(hwnd, jumps, 0);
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

pub(super) fn handles(wp: usize) -> bool {
    matches!(wp, ENABLE | ADD | EDIT | REMOVE | UP | DOWN)
        || (wp & 0xffff == LIST as usize && wp >> 16 == CBN_SELCHANGE as usize)
}

pub(super) unsafe fn command(hwnd: HWND, data: *mut Form<'_>, wp: usize) {
    let Some(connection) = &(*data).connection else {
        return;
    };
    let mut index = SendMessageW(GetDlgItem(hwnd, LIST), CB_GETCURSEL, 0, 0) as usize;
    // A nested form pumps messages for its owner. Release the borrow before opening it.
    let changed = match wp {
        ADD | EDIT => {
            let previous = if wp == EDIT {
                connection.jumps.get(index).cloned()
            } else {
                None
            };
            let Some(value) = edit(hwnd, previous.as_ref()) else {
                return;
            };
            Some(value)
        }
        ENABLE | REMOVE | UP | DOWN => None,
        _ => {
            update(hwnd, connection.jumps.len());
            return;
        }
    };
    let Some(connection) = &mut (*data).connection else {
        return;
    };
    let jumps = &mut connection.jumps;
    match wp {
        ENABLE => {}
        ADD => {
            index = jumps.len();
            jumps.push(changed.unwrap());
        }
        _ if index >= jumps.len() => return,
        EDIT => jumps[index] = changed.unwrap(),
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
        _ => return,
    }
    refresh(hwnd, jumps, index);
    connection.reset(hwnd);
}
