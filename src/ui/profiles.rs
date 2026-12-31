//! Connection-manager actions operate on profile indices, never list rows.
use super::{Activity, App, ids::*, sort::Key};
use crate::{config::Profile, dialog, win::*, worker::Worker};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::MB_ICONQUESTION};

impl App {
    pub(super) unsafe fn profile_index(&self) -> Option<usize> {
        selected(self.controls.list)
            .first()
            .and_then(|&i| self.rows.index(i))
    }

    pub(super) unsafe fn populate(&mut self) {
        let filter = text(self.controls.search).trim().to_lowercase();
        let previous = self.profile_index();
        let profiles = self.profiles.items();
        let mut visible: Vec<_> = (0..profiles.len())
            .filter(|&i| {
                let profile = &profiles[i];
                filter.is_empty()
                    || [&profile.name, &profile.target.host, &profile.target.user]
                        .iter()
                        .any(|field| field.to_lowercase().contains(&filter))
            })
            .collect();
        self.sort.arrange(&mut visible, |column, i| {
            let profile = &profiles[i];
            let field = match column {
                0 => &profile.name,
                1 => &profile.target.host,
                _ => &profile.target.user,
            };
            Key::Text(field.to_lowercase())
        });
        {
            let mut rows = self.rows.replace(self.controls.list);
            for index in visible {
                let profile = &profiles[index];
                rows.push(
                    index,
                    Icon::Server,
                    &[
                        &profile.name,
                        &format!("{}:{}", profile.target.host, profile.target.port),
                        &profile.target.user,
                    ],
                );
            }
        }
        if let Some(row) = previous.and_then(|index| self.rows.find(index)) {
            select(self.controls.list, row);
        }
        self.selection_changed();
        self.status(
            if self.activity.busy() {
                "正在连接…"
            } else if self.profiles.items().is_empty() {
                "新建连接以访问远程文件。"
            } else {
                "双击连接即可打开。"
            },
            MUTED,
        );
    }

    pub(super) unsafe fn refresh_profiles(&mut self) -> bool {
        match self.profiles.refresh() {
            Ok(true) => {
                self.rows = Default::default();
                self.populate();
                self.status("连接列表已更新，请重新选择。", MUTED);
            }
            Err(e) => self.status(&e.to_string(), FAILURE),
            Ok(false) => return false,
        }
        true
    }

    pub(super) unsafe fn start_connection(&mut self, profile: Profile) {
        self.status(&format!("正在连接 {}…", profile.name), MUTED);
        self.session = Some(Worker::connect(profile, self.profiles.base.clone()));
        self.activity = Activity::Request;
        self.selection_changed();
    }

    pub(super) unsafe fn leave_session(&mut self, hwnd: HWND) {
        self.session = None;
        self.directory = None;
        self.edit = None;
        self.activity = Activity::Idle;
        self.clear_progress();
        self.transfer = Default::default();
        self.switch(hwnd);
        if !self.refresh_profiles() {
            self.populate();
        }
    }

    pub(super) unsafe fn profile_command(&mut self, hwnd: HWND, id: u16) {
        if self.activity.busy() && id != SEARCH {
            return;
        }
        let index = self.profile_index();
        let result = match id {
            ADD | EDIT => {
                if id == EDIT && index.is_none() {
                    return;
                }
                let index = if id == EDIT { index } else { None };
                let Some(profile) = dialog::profile(
                    hwnd,
                    &self.profiles.base,
                    index.map(|i| &self.profiles.items()[i]),
                ) else {
                    return;
                };
                self.profiles.save(index, profile)
            }
            DELETE => {
                let Some(index) = index else {
                    return;
                };
                let name = &self.profiles.items()[index].name;
                if !confirm(
                    hwnd,
                    "删除连接",
                    &format!("删除连接 “{name}”？"),
                    MB_ICONQUESTION,
                ) {
                    return;
                }
                self.profiles.remove(index)
            }
            CONNECT => {
                if let Some(index) = index
                    && !self.refresh_profiles()
                {
                    self.start_connection(self.profiles.items()[index].clone());
                }
                return;
            }
            SEARCH => {
                self.populate();
                return;
            }
            _ => return,
        };
        match result {
            Ok(()) => {
                self.populate();
                self.status("连接列表已保存。", MUTED);
            }
            Err(e) => {
                self.rows = Default::default();
                self.populate();
                error(hwnd, &e.to_string());
            }
        }
    }
}
