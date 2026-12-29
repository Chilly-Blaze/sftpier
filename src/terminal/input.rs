use super::{Fonts, Input, Position, State, View};
use crate::win::{invalidate, wide};
use windows_sys::Win32::{
    Foundation::*,
    System::{DataExchange::*, Memory::*, Ole::CF_UNICODETEXT},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::WHEEL_DELTA},
};

fn special_key(key: u16, application: bool, shift: bool) -> Option<&'static [u8]> {
    Some(match key {
        VK_UP if application => b"\x1bOA",
        VK_DOWN if application => b"\x1bOB",
        VK_RIGHT if application => b"\x1bOC",
        VK_LEFT if application => b"\x1bOD",
        VK_HOME if application => b"\x1bOH",
        VK_END if application => b"\x1bOF",
        VK_UP => b"\x1b[A",
        VK_DOWN => b"\x1b[B",
        VK_RIGHT => b"\x1b[C",
        VK_LEFT => b"\x1b[D",
        VK_HOME => b"\x1b[H",
        VK_END => b"\x1b[F",
        VK_INSERT => b"\x1b[2~",
        VK_DELETE => b"\x1b[3~",
        VK_PRIOR => b"\x1b[5~",
        VK_NEXT => b"\x1b[6~",
        VK_TAB if shift => b"\x1b[Z",
        VK_F1 => b"\x1bOP",
        VK_F2 => b"\x1bOQ",
        VK_F3 => b"\x1bOR",
        VK_F4 => b"\x1bOS",
        VK_F5 => b"\x1b[15~",
        VK_F6 => b"\x1b[17~",
        VK_F7 => b"\x1b[18~",
        VK_F8 => b"\x1b[19~",
        VK_F9 => b"\x1b[20~",
        VK_F10 => b"\x1b[21~",
        VK_F11 => b"\x1b[23~",
        VK_F12 => b"\x1b[24~",
        _ => return None,
    })
}

impl View {
    unsafe fn zoom(&mut self, hwnd: HWND, steps: i32) {
        let size = (self.fonts.size + steps).clamp(9, 36);
        if size != self.fonts.size {
            self.fonts = Fonts::new(hwnd, size);
            self.resize(hwnd);
        }
    }

    pub(super) unsafe fn wheel(&mut self, hwnd: HWND, wp: WPARAM) {
        self.wheel_delta += (wp >> 16) as i16 as i32;
        let steps = self.wheel_delta / WHEEL_DELTA as i32;
        self.wheel_delta %= WHEEL_DELTA as i32;
        if steps == 0 {
            return;
        }
        if wp & super::MK_CONTROL != 0 {
            self.zoom(hwnd, steps);
        } else {
            self.selection = None;
            let screen = self.parser.screen_mut();
            screen.set_scrollback(
                screen
                    .scrollback()
                    .saturating_add_signed(steps as isize * 3),
            );
            invalidate(hwnd);
        }
    }

    pub(super) unsafe fn key(&mut self, hwnd: HWND, key: u16) -> bool {
        let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
        let shift = GetKeyState(VK_SHIFT as i32) < 0;
        match key {
            VK_OEM_PLUS | VK_ADD if ctrl => self.zoom(hwnd, 1),
            VK_OEM_MINUS | VK_SUBTRACT if ctrl => self.zoom(hwnd, -1),
            VK_C if ctrl && (shift || self.selected().is_some()) => self.copy(hwnd),
            VK_V if ctrl => self.paste(hwnd),
            VK_INSERT if shift => self.paste(hwnd),
            VK_A..=VK_Z if ctrl && GetKeyState(VK_MENU as i32) >= 0 => {
                self.send(hwnd, vec![(key - VK_A + 1) as u8]);
            }
            _ => {
                let Some(bytes) =
                    special_key(key, self.parser.screen().application_cursor(), shift)
                else {
                    return false;
                };
                self.send(hwnd, bytes.to_vec());
            }
        }
        true
    }

    pub(super) unsafe fn character(&mut self, hwnd: HWND, unit: u16) {
        if unit == 13 && matches!(self.state, State::Failed(_)) {
            self.start(hwnd);
            return;
        }
        if (0xd800..=0xdbff).contains(&unit) {
            self.high_surrogate = Some(unit);
            return;
        }
        let high = self.high_surrogate.take();
        let ch = match unit {
            8 => '\x7f',
            0xdc00..=0xdfff => {
                let Some(high) = high else { return };
                char::decode_utf16([high, unit])
                    .next()
                    .unwrap()
                    .unwrap_or(char::REPLACEMENT_CHARACTER)
            }
            _ => char::from_u32(unit.into()).unwrap_or(char::REPLACEMENT_CHARACTER),
        };
        self.send(hwnd, ch.encode_utf8(&mut [0; 4]).as_bytes().to_vec());
    }

    unsafe fn send(&mut self, hwnd: HWND, data: Vec<u8>) {
        if let Some(shell) = &self.shell
            && matches!(self.state, State::Running(_))
        {
            self.selection = None;
            self.parser.screen_mut().set_scrollback(0);
            let _ = shell.input.send(Input::Bytes(data));
            invalidate(hwnd);
        }
    }

    pub(super) fn position(&self, lp: LPARAM) -> Position {
        let (rows, cols) = self.parser.screen().size();
        let x = lp as i16 as i32 - self.fonts.left;
        let y = (lp >> 16) as i16 as i32 - self.fonts.top;
        let row = (y / self.fonts.height).clamp(0, i32::from(rows.get()) - 1) as u16;
        let mut col = (x / self.fonts.width).clamp(0, i32::from(cols.get()) - 1) as u16;
        if self
            .parser
            .screen()
            .cell(row, col)
            .is_some_and(|c| c.is_wide_continuation())
        {
            col = col.saturating_sub(1);
        }
        (row, col)
    }

    pub(super) fn selected(&self) -> Option<(Position, Position)> {
        let (a, b) = self.selection?;
        (a != b).then_some((a.min(b), a.max(b)))
    }

    pub(super) unsafe fn copy(&mut self, hwnd: HWND) {
        let Some(((row, col), (end_row, end_col))) = self.selected() else {
            return;
        };
        let screen = self.parser.screen();
        let value = screen.contents_between(row, col, end_row, end_col + 1);
        if value.is_empty() || OpenClipboard(hwnd) == 0 {
            return;
        }
        let data = wide(&value.replace('\n', "\r\n"));
        let handle = GlobalAlloc(GHND, data.len() * 2);
        if !handle.is_null() {
            let ptr = GlobalLock(handle);
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast(), data.len());
                GlobalUnlock(handle);
            }
            if ptr.is_null()
                || EmptyClipboard() == 0
                || SetClipboardData(CF_UNICODETEXT.into(), handle).is_null()
            {
                GlobalFree(handle);
            }
        }
        CloseClipboard();
        self.selection = None;
        invalidate(hwnd);
    }

    pub(super) unsafe fn paste(&mut self, hwnd: HWND) {
        if !matches!(self.state, State::Running(_)) || OpenClipboard(hwnd) == 0 {
            return;
        }
        let handle = GetClipboardData(CF_UNICODETEXT.into());
        if !handle.is_null() {
            let data = GlobalLock(handle).cast::<u16>();
            if !data.is_null() {
                let units = std::slice::from_raw_parts(data, GlobalSize(handle) / 2);
                let end = units.iter().position(|&c| c == 0).unwrap_or(units.len());
                let text = String::from_utf16_lossy(&units[..end]);
                GlobalUnlock(handle);
                let text = text
                    .replace("\r\n", "\r")
                    .replace('\n', "\r")
                    .replace('\x1b', "");
                if !text.is_empty() {
                    let text = if self.parser.screen().bracketed_paste() {
                        format!("\x1b[200~{text}\x1b[201~")
                    } else {
                        text
                    };
                    self.send(hwnd, text.into_bytes());
                }
            }
        }
        CloseClipboard();
    }
}
