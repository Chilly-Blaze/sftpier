//! The normal tools and search controls share one row. Button IDs are only
//! used for dispatch. Membership in a row is independent of numeric ordering.
use super::{Search, View};
use crate::win::*;
use windows_sys::Win32::{
    Foundation::*,
    UI::{Controls::*, WindowsAndMessaging::*},
};

pub const OPEN: u16 = 135;
pub const VIEW: u16 = 136;
pub const RIGHT: u16 = 137;
pub const BOTTOM: u16 = 138;
pub const HIDE: u16 = 139;
pub(super) const COPY_ALL: u16 = 140;
pub(super) const TRIM: u16 = 141;
pub(super) const RESET: u16 = 142;
pub(super) const FIND: u16 = 143;
pub(super) const QUERY: u16 = 144;
pub(super) const PREVIOUS: u16 = 145;
pub(super) const NEXT: u16 = 146;
pub(super) const CLOSE: u16 = 147;
const SEARCH_BUTTONS: [(u16, &str); 3] = [
    (PREVIOUS, "上一个匹配项"),
    (NEXT, "下一个匹配项"),
    (CLOSE, "关闭搜索"),
];
pub(super) const BUTTONS: [(u16, &str); 7] = [
    (FIND, "搜索终端 (Ctrl+F)"),
    (COPY_ALL, "复制全部输出"),
    (TRIM, "清除可见区域上方的历史"),
    (RESET, "重置终端"),
    (RIGHT, "停靠在右侧"),
    (BOTTOM, "停靠在下方"),
    (HIDE, "隐藏终端"),
];

pub(super) unsafe fn create(hwnd: HWND) {
    for (id, caption) in BUTTONS {
        button(hwnd, id, caption);
    }
    for (id, caption) in SEARCH_BUTTONS {
        ShowWindow(button(hwnd, id, caption), SW_HIDE);
    }
    let edit = child(
        hwnd,
        "EDIT",
        "",
        WS_TABSTOP | ES_AUTOHSCROLL as u32,
        0,
        QUERY,
    );
    SendMessageW(edit, EM_SETCUEBANNER, 1, wide("搜索终端").as_ptr() as isize);
}

pub(super) unsafe fn query_right(hwnd: HWND, width: i32) -> i32 {
    // Reserve enough width for both counters on a full 100,000-line log.
    width - scale(hwnd, if width >= scale(hwnd, 340) { 256 } else { 100 })
}

impl View {
    pub(super) unsafe fn search_bar(&mut self, hwnd: HWND, open: bool) {
        let edit = GetDlgItem(hwnd, QUERY.into());
        self.search = open.then(|| Search::new(text(edit), &self.parser));
        self.selection = None;
        self.resize(hwnd);
        let show = |id: u16, visible: bool| {
            ShowWindow(
                GetDlgItem(hwnd, id.into()),
                if visible { SW_SHOWNA } else { SW_HIDE },
            );
        };
        for (id, _) in BUTTONS {
            show(id, !open);
        }
        for (id, _) in SEARCH_BUTTONS {
            show(id, open);
        }
        show(QUERY, open);
    }

    pub(super) unsafe fn next_match(&mut self, hwnd: HWND, previous: bool) {
        if let Some(search) = &mut self.search
            && !search.scanning
        {
            let count = search.count.max(1);
            let delta = if previous { count - 1 } else { 1 };
            search.restart(&self.parser, (search.index + delta) % count);
            self.selection = None;
            invalidate(hwnd);
        }
    }

    pub(super) unsafe fn place_tools(&self, hwnd: HWND, bounds: RECT) {
        let s = |n| scale(hwnd, n);
        if self.search.is_some() {
            let edit = GetDlgItem(hwnd, QUERY.into());
            set_font(edit, self.fonts.title);
            let right = query_right(hwnd, bounds.right);
            let mut x = bounds.right - s(96);
            place_controls(&SEARCH_BUTTONS.map(|(id, _)| {
                let pos = x;
                x += s(30);
                (GetDlgItem(hwnd, id.into()), pos, s(5), s(28), s(27))
            }));
            place_controls(&[(edit, s(13), s(8), (right - s(19)).max(1), s(21))]);
        } else {
            let spacing = ((bounds.right - s(8)) / BUTTONS.len() as i32).clamp(1, s(32));
            let width = (spacing - s(4)).max(1);
            let mut left = bounds.right - s(7) - width - (BUTTONS.len() as i32 - 1) * spacing;
            let buttons = BUTTONS.map(|(id, _)| {
                let x = left;
                left += spacing;
                (GetDlgItem(hwnd, id.into()), x, s(5), width, s(27))
            });
            place_controls(&buttons);
        }
    }
}
