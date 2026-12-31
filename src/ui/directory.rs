//! File-list presentation, selection and navigation.
use super::{App, metrics::bytes};
use crate::{
    remote::{Directory, Entry},
    win::*,
    worker::Request,
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{Input::KeyboardAndMouse::SetFocus, WindowsAndMessaging::*},
};

impl App {
    pub(super) fn entry(&self, row: usize) -> Option<&Entry> {
        self.directory.as_ref()?.entries.get(self.rows.index(row)?)
    }

    pub(super) unsafe fn chosen(&self) -> Option<&Entry> {
        match selected(self.controls.list).as_slice() {
            [row] => self.entry(*row),
            _ => None,
        }
    }

    pub(super) unsafe fn selected_entries(&self) -> Vec<Entry> {
        selected(self.controls.list)
            .into_iter()
            .filter_map(|i| self.entry(i).cloned())
            .collect()
    }

    pub(super) unsafe fn browse(&mut self, path: String) {
        if !path.is_empty() && !path.contains(['\\', '\0']) && self.request(Request::Browse(path)) {
            self.status("正在读取目录…", MUTED);
        }
    }

    pub(super) unsafe fn browsed(&mut self, hwnd: HWND, dir: Directory) {
        if self
            .directory
            .as_ref()
            .is_some_and(|old| old.path != dir.path)
        {
            self.hide_filter();
            self.layout(hwnd);
            SetFocus(self.controls.list);
        }
        self.directory = Some(dir);
        self.render_directory();
    }

    pub(super) unsafe fn changed(&mut self, dir: Directory, name: &str, action: &str) {
        let highlight = dir.entries.iter().position(|entry| entry.name == name);
        self.directory = Some(dir);
        self.render_directory();
        if let Some(index) = highlight {
            self.rows.highlight(self.controls.list, index);
        }
        self.status(&format!("{action} · {name}"), STATUS_TEXT_SUCCESS);
    }

    pub(super) unsafe fn hide_filter(&mut self) {
        self.filtering = false;
        label(self.controls.filter, "");
        ShowWindow(self.controls.filter, SW_HIDE);
        ShowWindow(self.controls.close_filter, SW_HIDE);
    }

    pub(super) unsafe fn render_directory(&mut self) {
        let Some(dir) = &self.directory else {
            return;
        };
        let filter = text(self.controls.filter).trim().to_lowercase();
        label(self.controls.path, &dir.path);
        {
            let mut rows = self.rows.replace(self.controls.list);
            for (index, entry) in dir.entries.iter().enumerate() {
                if !filter.is_empty() && !entry.name.to_lowercase().contains(&filter) {
                    continue;
                }
                let icon = if entry.dir() {
                    Icon::Folder
                } else if entry.file() {
                    Icon::File
                } else {
                    Icon::Link
                };
                let size = if entry.file() {
                    entry.stat.size.map(bytes).unwrap_or_else(|| "—".into())
                } else {
                    "—".into()
                };
                let modified = entry
                    .stat
                    .mtime
                    .map(time_label)
                    .unwrap_or_else(|| "—".into());
                rows.push(index, icon, &[&entry.name, &size, &modified]);
            }
        }
        self.directory_status();
        self.selection_changed();
    }

    pub(super) unsafe fn directory_status(&self) {
        let Some(dir) = &self.directory else { return };
        let skipped = if dir.skipped == 0 {
            String::new()
        } else {
            format!(" · {} 个名称无法显示", dir.skipped)
        };
        if self.activity.stop().is_some() {
            self.update_progress();
        } else if !self.terminal.is_connected() {
            self.status("SSH 连接中断，刷新后重连。", FAILURE);
        } else if self.filtering {
            self.status(
                &format!(
                    "匹配 {} / {} 项{skipped}",
                    self.rows.len(),
                    dir.entries.len()
                ),
                MUTED,
            );
        } else if let Some(edit) = &self.edit {
            let (message, color) = edit.display();
            self.status(message, color);
        } else {
            self.status(
                &format!(
                    "已连接 · {} 个项目{skipped}  ·  Ctrl+F 筛选",
                    dir.entries.len()
                ),
                MUTED,
            );
        }
    }
}
