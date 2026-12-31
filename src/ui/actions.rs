//! Translate menu, button and keyboard commands into the same operations.
use super::{App, ids::*};
use crate::{
    config::Platform,
    dialog,
    remote::{self, Mutation, NewEntry},
    terminal,
    win::*,
    worker::Request,
};
use windows_sys::Win32::{
    Foundation::*,
    UI::{Controls::EM_SETSEL, Input::KeyboardAndMouse::SetFocus, WindowsAndMessaging::*},
};

impl App {
    pub(super) unsafe fn command(&mut self, hwnd: HWND, id: u16) {
        if id == TRANSFER_DETAIL {
            if let Some(detail) = &self.transfer.detail {
                MessageBoxW(
                    hwnd,
                    wide(detail).as_ptr(),
                    wide("传输详情").as_ptr(),
                    MB_OK,
                );
            }
            return;
        }
        if id == FIND {
            let field = if self.directory.is_some() {
                self.filtering = true;
                ShowWindow(self.controls.filter, SW_SHOW);
                ShowWindow(self.controls.close_filter, SW_SHOW);
                self.layout(hwnd);
                self.controls.filter
            } else {
                self.controls.search
            };
            SetFocus(field);
            SendMessageW(field, EM_SETSEL, 0, -1);
            return;
        }
        if self.directory.is_none() {
            self.profile_command(hwnd, id);
            return;
        }
        self.remote_command(hwnd, id);
    }

    unsafe fn remote_command(&mut self, hwnd: HWND, id: u16) {
        let Some(dir) = &self.directory else { return };
        match id {
            terminal::OPEN | terminal::RIGHT | terminal::BOTTOM | terminal::HIDE => {
                if let Some(worker) = &self.session {
                    self.terminal
                        .command(hwnd, id, &worker.profile, &self.profiles.base);
                    self.layout(hwnd);
                }
            }
            FILTER if self.filtering => self.render_directory(),
            CLOSE_FILTER if self.filtering => {
                self.hide_filter();
                self.render_directory();
                self.layout(hwnd);
                SetFocus(self.controls.list);
            }
            BACK if self.can_leave() => self.leave_session(hwnd),
            COPY_ABSOLUTE | COPY_NAME => self.copy_paths(hwnd, id),
            CREATE_FILE | CREATE_FOLDER | RENAME | COPY | REMOVE => self.mutate(hwnd, id),
            UPLOAD | DOWNLOAD | CANCEL_TRANSFER | FORCE_TRANSFER => self.transfer_command(hwnd, id),
            END_EDIT => self.end_edit(hwnd),
            UP => self.browse(remote::parent(&dir.path, dir.platform).to_owned()),
            REFRESH => self.browse(dir.path.clone()),
            GO => {
                let mut input = text(self.controls.path);
                if dir.platform == Platform::Windows {
                    input = remote::windows_path(&input);
                }
                if input.starts_with('/') {
                    self.browse(input);
                } else {
                    self.browse(remote::join(&dir.path, &input));
                }
            }
            CONNECT | OPEN_FOLDER | OPEN => {
                if let Some(entry) = self.chosen() {
                    if entry.dir() && id != OPEN {
                        self.browse(remote::join(&dir.path, &entry.name));
                    } else if entry.file() && id != OPEN_FOLDER {
                        self.open_file(hwnd, &entry.name.clone());
                    }
                }
            }
            _ => {}
        }
    }

    unsafe fn mutate(&mut self, hwnd: HWND, id: u16) {
        if self.activity.busy() {
            return;
        }
        let Some(dir) = &self.directory else {
            return;
        };
        let action = match id {
            CREATE_FILE | CREATE_FOLDER => {
                let (title, kind) = if id == CREATE_FOLDER {
                    ("新建文件夹", NewEntry::Folder)
                } else {
                    ("新建文件", NewEntry::File)
                };
                dialog::name(hwnd, title, "").map(|name| Mutation::Create { name, kind })
            }
            RENAME => self.chosen().and_then(|entry| {
                dialog::name(hwnd, "重命名", &entry.name).map(|to| Mutation::Rename {
                    from: entry.name.clone(),
                    to,
                })
            }),
            COPY => self
                .chosen()
                .filter(|entry| entry.file() || entry.dir())
                .map(|entry| Mutation::Copy(entry.name.clone())),
            REMOVE => {
                let names: Vec<_> = selected(self.controls.list)
                    .into_iter()
                    .filter_map(|i| self.entry(i).map(|entry| entry.name.clone()))
                    .collect();
                let question = match names.as_slice() {
                    [] => return,
                    [name] => {
                        format!("永久删除远程项目“{name}”？如果是文件夹，其中的内容也会删除。")
                    }
                    names => format!("永久删除选中的 {} 个远程项目及其中的内容？", names.len()),
                };
                confirm(hwnd, "删除远程项目", &question, MB_ICONWARNING)
                    .then_some(Mutation::Delete(names))
            }
            _ => return,
        };
        if let Some(action) = action
            && self.request(Request::Mutate {
                directory: dir.path.clone(),
                action,
            })
        {
            let message = match id {
                REMOVE => "正在删除远程项目…",
                COPY => "正在复制远程项目…",
                RENAME => "正在重命名…",
                CREATE_FOLDER => "正在新建文件夹…",
                _ => "正在新建文件…",
            };
            self.status(message, MUTED);
        }
    }
}
