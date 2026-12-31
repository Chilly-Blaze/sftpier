//! Connection commands resolve visible selections to typed snapshot indices.
//! A failed write may reload a newer snapshot, so never reuse indices on error.
mod reorder;
mod view;
pub(super) use reorder::{Reorder, profile_input};
pub(super) use view::Groups;

use super::{Activity, App, ids::*, rows::Row};
use crate::{
    config::{Destination, Profile},
    dialog,
    win::*,
    worker::Worker,
};
use std::io;
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::MB_ICONQUESTION};

impl App {
    pub(super) unsafe fn refresh_profiles(&mut self) -> bool {
        match self.profiles.refresh() {
            Ok(true) => {
                self.groups = Groups::default();
                self.show_profiles(Vec::new());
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

    unsafe fn saved_profiles(&mut self, hwnd: HWND, result: io::Result<Vec<Row>>) {
        match result {
            Ok(selection) => {
                label(self.controls.search, "");
                self.groups.reveal(&self.profiles, &selection);
                self.show_profiles(selection);
                self.status("连接列表已保存。", MUTED);
            }
            Err(e) => {
                self.groups = Groups::default();
                self.show_profiles(Vec::new());
                error(hwnd, &e.to_string());
            }
        }
    }

    pub(super) unsafe fn move_profiles(
        &mut self,
        hwnd: HWND,
        sources: &[usize],
        target: Destination,
    ) {
        let result = self.profiles.relocate(sources, target);
        if result.is_ok() {
            // A manual drop establishes a new default order.
            self.sort = Default::default();
            sort_indicator(self.controls.list, None);
        }
        self.saved_profiles(hwnd, result.map(|range| range.map(Row::Item).collect()));
    }

    pub(super) unsafe fn profile_command(&mut self, hwnd: HWND, id: u16) {
        if self.activity.busy() && id != SEARCH {
            return;
        }
        let selection = self.selected_profile_row();
        match (id, selection) {
            (SEARCH, _) => {
                self.groups
                    .search(!text(self.controls.search).trim().is_empty());
                self.populate();
            }
            (CONNECT, Some(Row::Group(i))) => {
                self.groups.toggle(i);
                self.populate();
            }
            (CONNECT, Some(Row::Item(i))) => {
                if !self.refresh_profiles() {
                    self.start_connection(self.profiles.items()[i].clone());
                }
            }
            (NEW_GROUP, _) => self.edit_group(hwnd, None),
            (EDIT, Some(Row::Group(i))) => self.edit_group(hwnd, Some(i)),
            (DELETE, Some(Row::Group(i))) => {
                let name = &self.profiles.groups()[i];
                if confirm(
                    hwnd,
                    "解散分组",
                    &format!("解散分组“{name}”？组内连接将全部保留。"),
                    MB_ICONQUESTION,
                ) {
                    let result = self.profiles.dissolve(i);
                    self.groups = Groups::default();
                    self.saved_profiles(hwnd, result.map(|_| Vec::new()));
                }
            }
            (ADD, _) => self.edit_profile(hwnd, None, None),
            (ADD_TO_GROUP, Some(Row::Group(i))) => self.edit_profile(hwnd, None, Some(i)),
            (EDIT, Some(Row::Item(i))) => self.edit_profile(hwnd, Some(i), None),
            (UNGROUP, Some(Row::Item(i))) => {
                self.move_profiles(hwnd, &[i], Destination::Group(None))
            }
            (DELETE, Some(Row::Item(i))) => {
                let name = &self.profiles.items()[i].name;
                if confirm(
                    hwnd,
                    "删除连接",
                    &format!("删除连接“{name}”？"),
                    MB_ICONQUESTION,
                ) {
                    let result = self.profiles.remove(i);
                    self.saved_profiles(hwnd, result.map(|_| Vec::new()));
                }
            }
            _ => {}
        }
    }

    unsafe fn edit_group(&mut self, hwnd: HWND, index: Option<usize>) {
        let (title, old) = match index {
            Some(i) => ("重命名分组", self.profiles.groups()[i].as_str()),
            None => ("新建分组", ""),
        };
        let Some(name) = dialog::name(hwnd, title, old) else {
            return;
        };
        let result = self.profiles.save_group(index, &name);
        self.saved_profiles(hwnd, result.map(|i| vec![Row::Group(i)]));
    }

    unsafe fn edit_profile(&mut self, hwnd: HWND, index: Option<usize>, group: Option<usize>) {
        let previous = index.map(|i| &self.profiles.items()[i]);
        let Some(profile) = dialog::profile(hwnd, &self.profiles.base, previous) else {
            return;
        };
        let result = if group.is_some() {
            self.profiles.add_to(group, profile)
        } else {
            self.profiles.save(index, profile)
        };
        let selected = result.map(|_| {
            vec![Row::Item(
                index.unwrap_or_else(|| self.profiles.items().len() - 1),
            )]
        });
        self.saved_profiles(hwnd, selected);
    }
}
