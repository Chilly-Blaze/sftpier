//! Resolve the clicked row before building a menu. Blank margins always
//! target the current directory or connection book, even with a selection.
use super::{
    App, EditStatus,
    ids::*,
    rows::{Row, hit_row, row_bounds},
};
use crate::win::{clear_selection, scale, select, selected, wide};
use std::ptr::null;
use windows_sys::Win32::{
    Foundation::*, Graphics::Gdi::ClientToScreen, UI::WindowsAndMessaging::*,
};

struct Popup(HMENU);

impl Popup {
    unsafe fn add(&self, id: u16, title: &str) {
        AppendMenuW(self.0, MF_STRING, id as usize, wide(title).as_ptr());
    }

    unsafe fn separator(&self) {
        AppendMenuW(self.0, MF_SEPARATOR, 0, null());
    }

    unsafe fn show(&self, hwnd: HWND, point: POINT) {
        let choice = TrackPopupMenu(
            self.0,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            hwnd,
            null(),
        );
        if choice != 0 {
            PostMessageW(hwnd, WM_COMMAND, choice as usize, 0);
        }
    }
}

impl Drop for Popup {
    fn drop(&mut self) {
        unsafe {
            DestroyMenu(self.0);
        }
    }
}

impl App {
    unsafe fn keyboard_anchor(&self, row: Option<usize>) -> POINT {
        let list = self.controls.list;
        let mut point = POINT {
            x: scale(list, 24),
            y: row
                .and_then(|i| row_bounds(list, i))
                .map_or(scale(list, 32), |r| r.bottom),
        };
        ClientToScreen(list, &mut point);
        point
    }

    pub(super) unsafe fn context_menu(&self, hwnd: HWND, point: POINT) {
        if self.activity.busy() && self.activity.stop().is_none() {
            return;
        }
        let list = self.controls.list;
        let mut indices = selected(list);
        let (point, hit) = if point.x == -1 && point.y == -1 {
            let row = indices.first().copied();
            (self.keyboard_anchor(row), row)
        } else {
            (point, hit_row(list, point))
        };
        if let Some(row) = hit {
            if !indices.contains(&row) || (self.directory.is_none() && indices.len() > 1) {
                clear_selection(list);
                select(list, row);
                indices = vec![row];
                self.selection_changed();
            }
        } else {
            indices.clear();
        }
        let menu = Popup(CreatePopupMenu());
        if self.directory.is_some() {
            self.file_menu(&menu, &indices);
        } else {
            self.profile_menu(&menu, hit.and_then(|row| self.rows.get(row)));
        }
        menu.show(hwnd, point);
    }

    unsafe fn profile_menu(&self, menu: &Popup, hit: Option<Row>) {
        match hit {
            Some(Row::Group(i)) => {
                menu.add(
                    CONNECT,
                    if self.groups.closed(i) {
                        "展开分组"
                    } else {
                        "收起分组"
                    },
                );
                menu.add(ADD_TO_GROUP, "在组内新建连接");
                menu.separator();
                menu.add(EDIT, "重命名分组");
                menu.add(DELETE, "解散分组");
            }
            Some(Row::Item(i)) => {
                menu.add(CONNECT, "连接");
                menu.add(EDIT, "编辑连接");
                if self.profiles.items()[i].group().is_some() {
                    menu.add(UNGROUP, "移出分组");
                }
                menu.separator();
                menu.add(DELETE, "删除连接");
            }
            None => {
                menu.add(ADD, "新建连接");
                menu.add(NEW_GROUP, "新建分组");
            }
        }
    }

    unsafe fn file_menu(&self, menu: &Popup, entries: &[usize]) {
        if self.activity.stop().is_some() {
            menu.add(CANCEL_TRANSFER, "取消传输");
            menu.add(FORCE_TRANSFER, "强制结束传输");
        } else if entries.is_empty() {
            menu.add(CREATE_FOLDER, "新建文件夹");
            menu.add(CREATE_FILE, "新建文件");
            menu.add(UPLOAD, "上传文件");
        } else {
            if let [index] = entries
                && let Some(entry) = self.entry(*index)
            {
                if entry.dir() {
                    menu.add(OPEN_FOLDER, "打开文件夹");
                } else if entry.file() && self.edit.is_none() {
                    menu.add(OPEN, "打开");
                }
                menu.add(RENAME, "重命名");
                if entry.file() || entry.dir() {
                    menu.add(COPY, "原地复制");
                }
                menu.separator();
            }
            menu.add(COPY_ABSOLUTE, "复制绝对路径");
            menu.add(COPY_NAME, "复制文件名");
            menu.separator();
            if entries.iter().all(|i| {
                self.entry(*i)
                    .is_some_and(|entry| entry.file() || entry.dir())
            }) {
                menu.add(DOWNLOAD, "下载所选");
            }
            menu.add(REMOVE, "删除");
        }
        if self.transfer.detail.is_some() {
            menu.add(TRANSFER_DETAIL, "查看传输详情");
        }
        if !self.activity.busy() {
            menu.add(FIND, "筛选当前目录\tCtrl+F");
            if let Some(edit) = &self.edit {
                menu.add(
                    END_EDIT,
                    if matches!(edit, EditStatus::Failed(_)) {
                        "保留编辑副本"
                    } else {
                        "结束编辑"
                    },
                );
            }
        }
    }
}
