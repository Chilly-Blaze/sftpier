//! Project connection and group indices into the shared report control.
//! A group has its own row identity, including when it has no members.
use super::{App, Row};
use crate::{
    config::{Profile, Profiles},
    ui::{
        rows::Update,
        sort::{Key, Sort},
    },
    win::*,
};

#[derive(Default)]
pub(in crate::ui) struct Groups {
    closed: Vec<usize>,
    // Searching starts expanded and never discards the unfiltered view.
    filtered: Option<Vec<usize>>,
}

impl Groups {
    pub(in crate::ui) fn closed(&self, index: usize) -> bool {
        self.filtered
            .as_ref()
            .unwrap_or(&self.closed)
            .contains(&index)
    }

    pub(super) fn toggle(&mut self, index: usize) {
        let closed = self.filtered.as_mut().unwrap_or(&mut self.closed);
        if let Some(i) = closed.iter().position(|&n| n == index) {
            closed.swap_remove(i);
        } else {
            closed.push(index);
        }
    }

    pub(super) fn search(&mut self, active: bool) {
        self.filtered = active.then(Vec::new);
    }

    pub(super) fn reveal(&mut self, book: &Profiles, selection: &[Row]) {
        self.search(false);
        // All newly saved or relocated connections have a common parent.
        if let Some(&Row::Item(item)) = selection.first()
            && let Some(group) = book.group_of(item)
        {
            self.closed.retain(|&i| i != group);
        }
    }
}

fn matches(profile: &Profile, filter: &str) -> bool {
    filter.is_empty()
        || [&profile.name, &profile.target.host, &profile.target.user]
            .iter()
            .any(|field| field.to_lowercase().contains(filter))
}

unsafe fn connections(rows: &mut Update<'_>, profiles: &[Profile], members: &[usize]) {
    for &i in members {
        let profile = &profiles[i];
        let host = format!("{}:{}", profile.target.host, profile.target.port);
        rows.push(
            Row::Item(i),
            Icon::Server,
            profile.group().is_some(),
            &[&profile.name, &host, &profile.target.user],
        );
    }
}

unsafe fn render(
    rows: &mut Update<'_>,
    book: &Profiles,
    groups: &Groups,
    filter: &str,
    sort: Sort,
) {
    let profiles = book.items();
    let names = book.groups();
    let mut visible: Vec<_> = (0..profiles.len()).collect();
    sort.arrange(&mut visible, |column, i| {
        let profile = &profiles[i];
        let field = match column {
            0 => &profile.name,
            1 => &profile.target.host,
            _ => &profile.target.user,
        };
        Key::Text(field.to_lowercase())
    });
    let mut folders: Vec<_> = (0..names.len()).collect();
    if matches!(sort, Sort::Ascending(0) | Sort::Descending(0)) {
        sort.arrange(&mut folders, |_, i| Key::Text(names[i].to_lowercase()));
    }
    let mut members = vec![Vec::new(); names.len()];
    let mut root = Vec::new();
    for i in visible {
        let profile = &profiles[i];
        if let Some(group) = book.group_of(i) {
            members[group].push(i);
        } else if matches(profile, filter) {
            root.push(i);
        }
    }
    for index in folders {
        let name = &names[index];
        let children = &mut members[index];
        if !filter.is_empty() && !name.to_lowercase().contains(filter) {
            children.retain(|&i| matches(&profiles[i], filter));
            if children.is_empty() {
                continue;
            }
        }
        let closed = groups.closed(index);
        let icon = if closed {
            Icon::Folder
        } else {
            Icon::OpenFolder
        };
        let arrow = if closed { "▸" } else { "▾" };
        let count = format!("{arrow}  {} 个连接", children.len());
        rows.push(Row::Group(index), icon, false, &[name, &count, ""]);
        if !closed {
            connections(rows, profiles, children);
        }
    }
    connections(rows, profiles, &root);
}

impl App {
    pub(in crate::ui) unsafe fn selected_profile_row(&self) -> Option<Row> {
        if self.directory.is_some() {
            return None;
        }
        self.rows.get(only_selected(self.controls.list)?)
    }

    pub(in crate::ui) unsafe fn populate(&mut self) {
        self.show_profiles(self.rows.selection(self.controls.list));
    }

    pub(super) unsafe fn show_profiles(&mut self, selection: Vec<Row>) {
        let filter = text(self.controls.search).trim().to_lowercase();
        if !filter.is_empty() && self.groups.filtered.is_none() {
            self.groups.search(true);
        }
        render(
            &mut self.rows.replace(&self.controls),
            &self.profiles,
            &self.groups,
            &filter,
            self.sort,
        );
        self.rows.restore(self.controls.list, selection);
        self.selection_changed();
        self.profile_hint();
    }

    pub(in crate::ui) unsafe fn profile_hint(&self) {
        self.status(
            if self.activity.busy() {
                "正在连接…"
            } else if self.profiles.items().is_empty() && self.profiles.groups().is_empty() {
                "新建连接，或右键空白处新建分组。"
            } else if self.rows.len() == 0 {
                "没有匹配的连接或分组。"
            } else {
                "双击打开 · 长按拖动排序或分组"
            },
            MUTED,
        );
    }
}
