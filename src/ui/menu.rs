//! Selection-aware context menu. Both mouse and keyboard use visible rows.
use super::{App, EditStatus, ids::*, rows::hit_row};
use crate::win::{scale, select, selected, wide};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::ClientToScreen,
    UI::{Controls::*, WindowsAndMessaging::*},
};

struct Popup(HMENU);

impl Drop for Popup {
    fn drop(&mut self) {
        unsafe {
            DestroyMenu(self.0);
        }
    }
}

impl App {
    unsafe fn menu_position(
        &self,
        hwnd: HWND,
        lp: LPARAM,
        indices: &[usize],
    ) -> (POINT, Option<usize>) {
        let mut x = (lp as u16 as i16) as i32;
        let mut y = ((lp >> 16) as u16 as i16) as i32;
        let keyboard = x == -1 && y == -1;
        if keyboard {
            let mut bounds = RECT::default();
            if let Some(&index) = indices.first() {
                SendMessageW(
                    self.controls.list,
                    LVM_GETITEMRECT,
                    index,
                    &mut bounds as *mut _ as isize,
                );
                let mut anchor = POINT {
                    x: bounds.left,
                    y: bounds.bottom,
                };
                ClientToScreen(self.controls.list, &mut anchor);
                x = anchor.x + scale(hwnd, 24);
                y = anchor.y;
            } else {
                GetWindowRect(self.controls.list, &mut bounds);
                x = bounds.left + scale(hwnd, 24);
                y = bounds.top + scale(hwnd, 32);
            }
        }
        let hit = if keyboard {
            indices.first().copied()
        } else {
            hit_row(self.controls.list, POINT { x, y })
        };
        (POINT { x, y }, hit)
    }

    pub(super) unsafe fn context_menu(&self, hwnd: HWND, lp: LPARAM) {
        if self.directory.is_none() || (self.activity.busy() && self.activity.stop().is_none()) {
            return;
        }
        let indices = selected(self.controls.list);
        let (POINT { x, y }, hit) = self.menu_position(hwnd, lp, &indices);
        let menu = Popup(CreatePopupMenu());
        let add = |id, title| {
            AppendMenuW(menu.0, MF_STRING, id as usize, wide(title).as_ptr());
        };
        if self.activity.stop().is_some() {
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
                    self.controls.list,
                    LVM_SETITEMSTATE,
                    usize::MAX,
                    &state as *const _ as isize,
                );
                select(self.controls.list, index);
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
                } else if entry.file() && self.edit.is_none() {
                    add(OPEN, "打开");
                }
                add(RENAME, "重命名");
                if entry.file() || entry.dir() {
                    add(COPY, "原地复制");
                }
            }
            AppendMenuW(menu.0, MF_SEPARATOR, 0, std::ptr::null());
            add(COPY_ABSOLUTE, "复制绝对路径");
            add(COPY_NAME, "复制文件名");
            AppendMenuW(menu.0, MF_SEPARATOR, 0, std::ptr::null());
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
        if self.transfer.detail.is_some() {
            add(TRANSFER_DETAIL, "查看传输详情");
        }
        if !self.activity.busy() {
            add(FIND, "筛选当前目录\tCtrl+F");
        }
        if self.edit.is_some() && !self.activity.busy() {
            add(
                END_EDIT,
                if matches!(self.edit, Some(EditStatus::Failed(_))) {
                    "保留编辑副本"
                } else {
                    "结束编辑"
                },
            );
        }
        let choice = TrackPopupMenu(
            menu.0,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            x,
            y,
            0,
            hwnd,
            std::ptr::null(),
        );
        if choice != 0 {
            PostMessageW(hwnd, WM_COMMAND, choice as usize, 0);
        }
    }
}
