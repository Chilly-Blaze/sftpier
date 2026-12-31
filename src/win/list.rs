//! Common Controls list views. Both connection and remote lists share
//! selection, column and text handling.
use super::{Icon, PANEL, child, wide};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{Controls::*, WindowsAndMessaging::*},
};

pub unsafe fn list(parent: HWND, id: u16) -> HWND {
    let list = child(
        parent,
        "SysListView32",
        "",
        WS_TABSTOP | LVS_REPORT | LVS_SHOWSELALWAYS,
        0,
        id,
    );
    let flags = LVS_EX_DOUBLEBUFFER | LVS_EX_FULLROWSELECT | LVS_EX_LABELTIP;
    SendMessageW(
        list,
        LVM_SETEXTENDEDLISTVIEWSTYLE,
        flags as usize,
        flags as isize,
    );
    SendMessageW(list, LVM_SETBKCOLOR, 0, PANEL as isize);
    SendMessageW(list, LVM_SETTEXTBKCOLOR, 0, PANEL as isize);
    list
}

unsafe fn next_selected(list: HWND, after: usize) -> Option<usize> {
    let row = SendMessageW(list, LVM_GETNEXTITEM, after, LVNI_SELECTED as isize);
    usize::try_from(row).ok()
}

pub unsafe fn only_selected(list: HWND) -> Option<usize> {
    if SendMessageW(list, LVM_GETSELECTEDCOUNT, 0, 0) != 1 {
        return None;
    }
    next_selected(list, usize::MAX)
}

pub unsafe fn selected(list: HWND) -> Vec<usize> {
    let mut selection = Vec::new();
    let mut after = usize::MAX;
    while let Some(row) = next_selected(list, after) {
        selection.push(row);
        after = row;
    }
    selection
}

pub unsafe fn clear_selection(list: HWND) {
    set_state(list, usize::MAX, LVIS_SELECTED | LVIS_FOCUSED, 0);
}

pub unsafe fn select(list: HWND, index: usize) {
    let flags = LVIS_SELECTED | LVIS_FOCUSED;
    set_state(list, index, flags, flags);
    SendMessageW(list, LVM_SETSELECTIONMARK, 0, index as isize);
    SendMessageW(list, LVM_ENSUREVISIBLE, index, 0);
}

pub unsafe fn mark_selected(list: HWND, index: usize, selected: bool) {
    set_state(
        list,
        index,
        LVIS_SELECTED,
        if selected { LVIS_SELECTED } else { 0 },
    );
}

unsafe fn set_state(list: HWND, index: usize, mask: u32, state: u32) {
    let item = LVITEMW {
        stateMask: mask,
        state,
        ..Default::default()
    };
    SendMessageW(list, LVM_SETITEMSTATE, index, &item as *const _ as isize);
}

pub unsafe fn column(list: HWND, index: usize, label: &str, width: i32) {
    let mut title = wide(label);
    let col = LVCOLUMNW {
        mask: LVCF_TEXT | LVCF_WIDTH | LVCF_SUBITEM,
        cx: width,
        pszText: title.as_mut_ptr(),
        iSubItem: index as i32,
        ..Default::default()
    };
    SendMessageW(list, LVM_INSERTCOLUMNW, index, &col as *const _ as isize);
}

pub unsafe fn sort_indicator(list: HWND, active: Option<(usize, bool)>) {
    let header = SendMessageW(list, LVM_GETHEADER, 0, 0) as HWND;
    for index in 0..SendMessageW(header, HDM_GETITEMCOUNT, 0, 0) {
        let index = index as usize;
        let mut item = HDITEMW {
            mask: HDI_FORMAT,
            ..Default::default()
        };
        if SendMessageW(header, HDM_GETITEMW, index, &mut item as *mut _ as isize) != 0 {
            item.fmt &= !(HDF_SORTUP | HDF_SORTDOWN);
            if let Some((_, ascending)) = active.filter(|&(i, _)| i == index) {
                item.fmt |= if ascending { HDF_SORTUP } else { HDF_SORTDOWN };
            }
            SendMessageW(header, HDM_SETITEMW, index, &item as *const _ as isize);
        }
    }
}

pub unsafe fn row(list: HWND, index: usize, icon: Icon, indent: bool, cells: &[&str]) {
    for (column, text) in cells.iter().enumerate() {
        let mut value = wide(text);
        let item = LVITEMW {
            mask: if column == 0 {
                LVIF_TEXT | LVIF_IMAGE | LVIF_INDENT
            } else {
                LVIF_TEXT
            },
            iImage: icon as i32,
            iIndent: i32::from(indent),
            iItem: index as i32,
            iSubItem: column as i32,
            pszText: value.as_mut_ptr(),
            ..Default::default()
        };
        if column == 0 {
            SendMessageW(list, LVM_INSERTITEMW, 0, &item as *const _ as isize);
        } else {
            SendMessageW(list, LVM_SETITEMTEXTW, index, &item as *const _ as isize);
        }
    }
}
