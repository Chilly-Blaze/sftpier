//! A visible row always maps to the original model index. The same guard
//! rebuilds both lists and restores redraw on every exit path.
use super::Controls;
use crate::win::{
    BLUSH, CANVAS, Icon, PANEL, animations, blend, invalidate, mark_selected, row, select, selected,
};
use std::time::Instant;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::*, WindowsAndMessaging::*},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum Row {
    Item(usize),
    Group(usize),
}

#[derive(Default)]
pub(super) struct Rows {
    visible: Vec<Row>,
    hovered: Option<(usize, Instant)>,
    pulse: Option<(usize, Instant)>,
}

impl Rows {
    pub(super) fn get(&self, row: usize) -> Option<Row> {
        self.visible.get(row).copied()
    }

    pub(super) fn index(&self, row: usize) -> Option<usize> {
        match self.get(row)? {
            Row::Item(index) => Some(index),
            Row::Group(_) => None,
        }
    }

    pub(super) unsafe fn selection(&self, list: HWND) -> Vec<Row> {
        selected(list)
            .into_iter()
            .filter_map(|row| self.get(row))
            .collect()
    }

    pub(super) fn find(&self, item: Row) -> Option<usize> {
        self.visible.iter().position(|&target| target == item)
    }

    pub(super) fn len(&self) -> usize {
        self.visible.len()
    }

    pub(super) unsafe fn restore(&self, list: HWND, mut indices: Vec<Row>) {
        if indices.is_empty() {
            return;
        }
        indices.sort_unstable();
        let mut focused = false;
        for (row, index) in self.visible.iter().enumerate() {
            if indices.binary_search(index).is_ok() {
                if focused {
                    mark_selected(list, row, true);
                } else {
                    select(list, row);
                    focused = true;
                }
            }
        }
    }

    pub(super) unsafe fn replace<'a>(&'a mut self, controls: &'a Controls) -> Update<'a> {
        let list = controls.list;
        self.visible.clear();
        self.pulse = None;
        self.hovered = None;
        SendMessageW(list, WM_SETREDRAW, 0, 0);
        SendMessageW(list, LVM_DELETEALLITEMS, 0, 0);
        Update {
            controls,
            visible: &mut self.visible,
        }
    }

    pub(super) unsafe fn highlight(&mut self, list: HWND, index: usize) {
        if let Some(row) = self.find(Row::Item(index)) {
            select(list, row);
            self.pulse = animations().then(|| (row, Instant::now()));
            invalidate(list);
        }
    }

    pub(super) unsafe fn tick(&mut self, list: HWND) {
        let mut point = POINT::default();
        GetCursorPos(&mut point);
        let row = if WindowFromPoint(point) == list {
            hit_row(list, point)
        } else {
            None
        };
        let changed = row != self.hovered.map(|(index, _)| index);
        if changed {
            self.hovered = row.map(|i| (i, Instant::now()));
        }
        let pulsing = self.pulse.is_some();
        if self
            .pulse
            .is_some_and(|(_, at)| at.elapsed().as_millis() >= 200)
        {
            self.pulse = None;
        }
        if changed
            || pulsing
            || self
                .hovered
                .is_some_and(|(_, at)| at.elapsed().as_millis() < 180)
        {
            invalidate(list);
        }
    }

    pub(super) unsafe fn background(&self, row: usize) -> u32 {
        let mut background = if row.is_multiple_of(2) { PANEL } else { CANVAS };
        if let Some((_, start)) = self.pulse.filter(|(i, _)| *i == row) {
            background = blend(
                background,
                BLUSH,
                1.0 - (start.elapsed().as_secs_f32() / 0.2).min(1.0),
            );
        }
        if let Some((_, start)) = self.hovered.filter(|(i, _)| *i == row) {
            let amount = if animations() {
                (start.elapsed().as_secs_f32() / 0.16).min(1.0)
            } else {
                1.0
            };
            background = blend(background, BLUSH, amount);
        }
        background
    }
}

pub(super) struct Update<'a> {
    controls: &'a Controls,
    visible: &'a mut Vec<Row>,
}

impl Update<'_> {
    pub(super) unsafe fn push(&mut self, item: Row, icon: Icon, indent: bool, cells: &[&str]) {
        row(self.controls.list, self.visible.len(), icon, indent, cells);
        self.visible.push(item);
    }
}

impl Drop for Update<'_> {
    fn drop(&mut self) {
        unsafe {
            SendMessageW(self.controls.list, WM_SETREDRAW, 1, 0);
            self.controls.fit_rows();
            invalidate(self.controls.list);
        }
    }
}

pub(super) unsafe fn row_bounds(list: HWND, row: usize) -> Option<RECT> {
    let mut bounds = RECT::default();
    (SendMessageW(list, LVM_GETITEMRECT, row, &mut bounds as *mut _ as isize) != 0)
        .then_some(bounds)
}

pub(super) unsafe fn hit_row(list: HWND, point: POINT) -> Option<usize> {
    let mut hit = LVHITTESTINFO {
        pt: point,
        ..Default::default()
    };
    ScreenToClient(list, &mut hit.pt);
    let mut client = RECT::default();
    GetClientRect(list, &mut client);
    if PtInRect(&client, hit.pt) == 0 {
        return None;
    }
    let index = SendMessageW(list, LVM_SUBITEMHITTEST, 0, &mut hit as *mut _ as isize);
    usize::try_from(index).ok()
}

#[test]
fn filtered_rows_and_highlights_use_the_same_index_mapping() {
    let rows = Rows {
        visible: vec![Row::Group(4), Row::Item(4), Row::Item(7)],
        ..Default::default()
    };
    assert_eq!(rows.index(1), Some(4));
    assert_eq!(rows.index(0), None);
    assert_eq!(rows.find(Row::Group(4)), Some(0));
    assert_eq!(rows.find(Row::Item(4)), Some(1));
    assert_eq!(rows.find(Row::Item(0)), None);
    assert_eq!(rows.index(3), None);
}
