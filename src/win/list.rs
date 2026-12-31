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

pub unsafe fn selected(list: HWND) -> Vec<usize> {
    let mut selection = Vec::new();
    let mut index = -1isize;
    loop {
        index = SendMessageW(
            list,
            LVM_GETNEXTITEM,
            index as usize,
            LVNI_SELECTED as isize,
        );
        if index < 0 {
            return selection;
        }
        selection.push(index as usize);
    }
}

pub unsafe fn select(list: HWND, index: usize) {
    let item = LVITEMW {
        stateMask: LVIS_SELECTED | LVIS_FOCUSED,
        state: LVIS_SELECTED | LVIS_FOCUSED,
        ..Default::default()
    };
    SendMessageW(list, LVM_SETITEMSTATE, index, &item as *const _ as isize);
    SendMessageW(list, LVM_ENSUREVISIBLE, index, 0);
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

pub unsafe fn row(list: HWND, index: usize, icon: Icon, cells: &[&str]) {
    for (column, text) in cells.iter().enumerate() {
        let mut value = wide(text);
        let item = LVITEMW {
            mask: if column == 0 {
                LVIF_TEXT | LVIF_IMAGE
            } else {
                LVIF_TEXT
            },
            iImage: icon as i32,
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
