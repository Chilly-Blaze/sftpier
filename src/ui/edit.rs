//! UI for working-copy monitoring. The editor and its files belong to the worker.
use super::App;
use crate::{
    dialog, editor,
    transfer::CollisionChoice,
    win::*,
    worker::{Command, EditEvent, Request},
};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};

pub(super) enum EditStatus {
    Watching(String),
    Saved(String),
    Failed(String),
}

impl EditStatus {
    pub(super) fn display(&self) -> (&str, u32) {
        match self {
            Self::Watching(message) => (message, MUTED),
            Self::Saved(message) => (message, STATUS_TEXT_SUCCESS),
            Self::Failed(message) => (message, FAILURE),
        }
    }
}

impl App {
    pub(super) unsafe fn open_file(&mut self, hwnd: HWND, name: &str) {
        if self.activity.busy() || self.edit.is_some() {
            return;
        }
        let Some(dir) = &self.directory else { return };
        if !editor::supported(name)
            && !confirm(
                hwnd,
                "选择打开方式",
                &format!(
                    "轻栈不支持直接打开“{name}”。\n\n是否通过 Windows「打开方式」选择应用进行编辑？保存后会自动回传。请仅打开可信文件。"
                ),
                MB_ICONWARNING,
            )
        {
            return;
        }
        if self.request(Request::Open {
            directory: dir.path.clone(),
            name: name.to_owned(),
        }) {
            self.status("正在下载并打开…", MUTED);
        }
    }

    pub(super) unsafe fn edit_opened(&mut self, hwnd: HWND, name: String) {
        self.edit_status(EditStatus::Watching(format!("正在监视保存 · {name}")));
        self.layout(hwnd);
    }

    unsafe fn edit_status(&mut self, edit: EditStatus) {
        if self.activity.stop().is_none() {
            let (message, color) = edit.display();
            self.status(message, color);
        }
        self.edit = Some(edit);
    }

    pub(super) unsafe fn edit_event(&mut self, hwnd: HWND, event: EditEvent) {
        match event {
            EditEvent::Conflict(name, overwrite) => {
                let reply = match dialog::collision(hwnd, &name, overwrite, dialog::Collision::Edit)
                {
                    CollisionChoice::Rename(name) => Command::ResolveEdit(Some(name)),
                    CollisionChoice::Overwrite => Command::ResolveEdit(None),
                    CollisionChoice::Cancel => Command::KeepEdit,
                };
                self.send_edit(reply);
            }
            EditEvent::Saved(name) => {
                self.edit_status(EditStatus::Saved(format!("已回传 · {name}")))
            }
            EditEvent::Failed(message) => {
                self.edit_status(EditStatus::Failed(message.clone()));
                error(hwnd, &message);
            }
            EditEvent::Finished(name) => {
                self.edit_closed(hwnd);
                self.status(&format!("编辑结束 · 已清理 {name}"), STATUS_TEXT_SUCCESS);
            }
            EditEvent::Kept(path) => {
                self.edit_closed(hwnd);
                self.status("已结束监视，保留本地副本。", MUTED);
                MessageBoxW(
                    hwnd,
                    wide(&path).as_ptr(),
                    wide("本地工作副本").as_ptr(),
                    MB_OK,
                );
            }
        }
    }

    fn send_edit(&self, command: Command) {
        if let Some(worker) = &self.session {
            let _ = worker.commands.send(command);
        }
    }

    unsafe fn edit_closed(&mut self, hwnd: HWND) {
        self.edit = None;
        self.layout(hwnd);
        self.selection_changed();
    }

    pub(super) unsafe fn end_edit(&mut self, hwnd: HWND) {
        let Some(edit) = &self.edit else { return };
        if let EditStatus::Failed(message) = edit {
            if confirm(
                hwnd,
                "保留本地副本",
                &format!("{message}\n\n结束监视并保留本地副本？"),
                MB_ICONWARNING,
            ) {
                self.send_edit(Command::KeepEdit);
            }
        } else if confirm(
            hwnd,
            "结束编辑",
            "请先在编辑器内保存需要回传的更改并关闭该文件。确认结束编辑会话？",
            MB_ICONQUESTION,
        ) {
            self.send_edit(Command::FinishEdit);
            self.status("正在检查最终保存并清理…", MUTED);
        }
    }
}
