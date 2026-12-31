//! File-list presentation, selection and navigation.
use super::{App, metrics::bytes, rows::Row, sort::Key};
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
        self.entry(only_selected(self.controls.list)?)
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
        if highlight.is_some()
            && self.filtering
            && !name
                .to_lowercase()
                .contains(&text(self.controls.filter).trim().to_lowercase())
        {
            label(self.controls.filter, "");
        }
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
        label(self.controls.path, &dir.path);
        self.render_entries();
        self.directory_status();
        self.selection_changed();
    }

    pub(super) unsafe fn render_entries(&mut self) {
        let Some(dir) = &self.directory else { return };
        let filter = text(self.controls.filter).trim().to_lowercase();
        let mut visible: Vec<_> = (0..dir.entries.len())
            .filter(|&i| filter.is_empty() || dir.entries[i].name.to_lowercase().contains(&filter))
            .collect();
        self.sort.arrange(&mut visible, |column, i| {
            let entry = &dir.entries[i];
            match column {
                0 => Key::Text(entry.name.to_lowercase()),
                1 => entry.file_size().into(),
                _ => entry.stat.mtime.into(),
            }
        });
        let mut rows = self.rows.replace(&self.controls);
        for index in visible {
            let entry = &dir.entries[index];
            let icon = if entry.dir() {
                Icon::Folder
            } else if entry.file() {
                Icon::File
            } else {
                Icon::Link
            };
            let size = entry.file_size().map(bytes).unwrap_or_else(|| "—".into());
            let modified = entry
                .stat
                .mtime
                .map(time_label)
                .unwrap_or_else(|| "—".into());
            rows.push(
                Row::Item(index),
                icon,
                false,
                &[&entry.name, &size, &modified],
            );
        }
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
