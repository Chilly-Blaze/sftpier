//! Name entry and conflict resolution share validation and the same text field.
use super::{
    layout::{ACCEPT, CANCEL, FIRST, Layout, OVERWRITE, Panel, TOP},
    runtime::{self, Decision, Page},
};
use crate::{
    filename::{copy_name, require_leaf},
    transfer::CollisionChoice,
    win::text,
};
use std::io;
use windows_sys::Win32::{Foundation::*, UI::WindowsAndMessaging::*};

#[derive(Clone, Copy)]
pub(crate) enum Collision {
    Upload { directory: bool },
    Edit,
}

#[derive(Clone, Copy)]
struct Conflict<'a> {
    name: &'a str,
    overwrite: bool,
    kind: Collision,
}

struct Name<'a> {
    value: &'a str,
    conflict: Option<Conflict<'a>>,
    result: CollisionChoice,
}

pub(crate) unsafe fn name(owner: HWND, title: &str, value: &str) -> Option<String> {
    let mut page = Name {
        value,
        conflict: None,
        result: CollisionChoice::Cancel,
    };
    runtime::show(owner, title, &mut page);
    if let CollisionChoice::Rename(value) = page.result {
        Some(value)
    } else {
        None
    }
}

pub(crate) unsafe fn collision(
    owner: HWND,
    name: &str,
    overwrite: bool,
    kind: Collision,
) -> CollisionChoice {
    let (title, directory) = match kind {
        Collision::Upload { directory } => ("上传目标已存在", directory),
        Collision::Edit => ("远端文件已更改", false),
    };
    let initial = copy_name(name, directory, 1);
    let mut page = Name {
        value: &initial,
        conflict: Some(Conflict {
            name,
            overwrite,
            kind,
        }),
        result: CollisionChoice::Cancel,
    };
    runtime::show(owner, title, &mut page);
    page.result
}

impl Page for Name<'_> {
    fn layout(&self) -> Layout {
        Layout::name(self.conflict.is_some())
    }

    unsafe fn create(&self, panel: &Panel) {
        let Some(conflict) = self.conflict else {
            panel.field(FIRST, TOP, "名称", self.value);
            panel.save_cancel();
            return;
        };
        let (title, accept, cancel) = match conflict.kind {
            Collision::Upload { .. } => ("上传名称", "重命名", "取消"),
            Collision::Edit => ("另存名称", "另存为", "保留本地"),
        };
        let hint = match (conflict.kind, conflict.overwrite) {
            (Collision::Upload { .. }, true) => "可修改上传名称以保留两个文件，或覆盖远端文件。",
            (Collision::Upload { .. }, false) => "已有同名项目，请修改上传名称以保留原项目。",
            (Collision::Edit, _) => "自动回传已暂停。另存为会在远端同一目录创建副本。",
        };
        panel.control(
            0,
            "STATIC",
            conflict.name,
            WS_VISIBLE | 0x4080,
            [18, TOP, 460, 26],
        );
        panel.control(0, "STATIC", hint, WS_VISIBLE, [18, TOP + 29, 460, 26]);
        panel.field(FIRST, TOP + panel.layout.header, title, self.value);
        panel.footer(ACCEPT, accept, BS_OWNERDRAW);
        panel.footer(CANCEL, cancel, BS_OWNERDRAW);
        if conflict.overwrite {
            panel.footer(OVERWRITE, "覆盖远端", BS_OWNERDRAW);
        }
    }

    unsafe fn command(&mut self, hwnd: HWND, wp: WPARAM) -> io::Result<Decision> {
        self.result = match wp {
            ACCEPT => {
                let value = text(GetDlgItem(hwnd, FIRST.into()));
                require_leaf(&value)?;
                if self.conflict.is_some_and(|item| item.name == value) {
                    return Err(io::Error::other("请输入与原文件不同的名称。"));
                }
                CollisionChoice::Rename(value)
            }
            OVERWRITE if self.conflict.is_some_and(|item| item.overwrite) => {
                CollisionChoice::Overwrite
            }
            _ => return Ok(Decision::Stay),
        };
        Ok(Decision::Close)
    }
}
