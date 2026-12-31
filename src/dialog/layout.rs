//! Logical coordinates shared by all pages. Convert to pixels at the edge.
use crate::win::{child, scale, set_font};
use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::Gdi::HFONT,
    UI::{Controls::EM_SETLIMITTEXT, WindowsAndMessaging::*},
};

pub(super) const ROW: i32 = 42;
pub(super) const TOP: i32 = 18;
pub(super) const FIRST: u16 = 100;
pub(super) const ACCEPT: usize = 1;
pub(super) const CANCEL: usize = 2;
pub(super) const OVERWRITE: usize = 4;

#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub margin: i32,
    rows: i32,
    pub header: i32,
}

impl Layout {
    pub(super) fn endpoint(rows: i32) -> Self {
        Self {
            margin: 14,
            rows,
            header: 0,
        }
    }

    pub(super) fn name(conflict: bool) -> Self {
        Self {
            margin: 0,
            rows: 1,
            header: if conflict { 74 } else { 0 },
        }
    }

    pub(super) fn width(self) -> i32 {
        510 + self.margin
    }
    pub(super) fn height(self) -> i32 {
        112 + self.header + self.rows * ROW
    }
    pub(super) fn footer(self) -> i32 {
        TOP + self.header + self.rows * ROW + 6
    }
    pub(super) fn input_x(self) -> i32 {
        164 + self.margin
    }

    pub(super) unsafe fn move_footer(self, hwnd: HWND, id: usize) {
        let x = match id {
            ACCEPT => 274 + self.margin,
            CANCEL => 378 + self.margin,
            _ => 18,
        };
        place(
            hwnd,
            GetDlgItem(hwnd, id as i32),
            [x, self.footer(), 92, 33],
        );
    }
}

pub(super) unsafe fn place(hwnd: HWND, control: HWND, [x, y, w, h]: [i32; 4]) {
    let s = |n| scale(hwnd, n);
    MoveWindow(control, s(x), s(y), s(w), s(h), 0);
}

pub(super) struct Panel {
    pub hwnd: HWND,
    pub font: HFONT,
    pub layout: Layout,
}

impl Panel {
    pub(super) unsafe fn control(
        &self,
        id: usize,
        class: &str,
        title: &str,
        style: u32,
        rect: [i32; 4],
    ) -> HWND {
        let ex = if class == "EDIT" { WS_EX_CLIENTEDGE } else { 0 };
        let handle = child(self.hwnd, class, title, style, ex, id as u16);
        set_font(handle, self.font);
        place(self.hwnd, handle, rect);
        handle
    }

    pub(super) unsafe fn caption(&self, y: i32, title: &str) {
        self.control(0, "STATIC", title, WS_VISIBLE | 0x0200, [18, y, 138, 30]);
    }

    pub(super) unsafe fn combo(&self, id: usize, y: i32, height: i32) -> HWND {
        self.control(
            id,
            "COMBOBOX",
            "",
            WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWNLIST as u32 | CBS_HASSTRINGS as u32,
            [self.layout.input_x(), y, 306, height],
        )
    }

    pub(super) unsafe fn field(&self, id: u16, y: i32, title: &str, value: &str) {
        self.caption(y, title);
        self.edit(id, y, 306, value, WS_VISIBLE);
    }

    pub(super) unsafe fn edit(&self, id: u16, y: i32, width: i32, value: &str, style: u32) -> HWND {
        let edit = self.control(
            id.into(),
            "EDIT",
            value,
            style | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            [self.layout.input_x(), y, width, 30],
        );
        SendMessageW(edit, EM_SETLIMITTEXT, 4096, 0);
        edit
    }

    pub(super) unsafe fn button(&self, id: usize, title: &str, rect: [i32; 4]) -> HWND {
        self.control(id, "BUTTON", title, WS_VISIBLE | WS_TABSTOP, rect)
    }

    pub(super) unsafe fn footer(&self, id: usize, title: &str, style: i32) {
        let button = child(
            self.hwnd,
            "BUTTON",
            title,
            WS_VISIBLE | WS_TABSTOP | style as u32,
            0,
            id as u16,
        );
        set_font(button, self.font);
        self.layout.move_footer(self.hwnd, id);
    }

    pub(super) unsafe fn save_cancel(&self) {
        self.footer(ACCEPT, "保存", BS_DEFPUSHBUTTON);
        self.footer(CANCEL, "取消", BS_PUSHBUTTON);
    }
}

pub(super) unsafe fn checked(hwnd: HWND, id: usize) -> bool {
    SendMessageW(GetDlgItem(hwnd, id as i32), BM_GETCHECK, 0, 0) == 1
}

#[test]
fn expanding_a_profile_moves_the_footer_with_the_window() {
    let closed = Layout::endpoint(8);
    let open = Layout::endpoint(8 + super::jumps::ROWS);
    assert_eq!(
        closed.height() - closed.footer(),
        open.height() - open.footer()
    );
    assert_eq!(open.height() - closed.height(), super::jumps::ROWS * ROW);
}
