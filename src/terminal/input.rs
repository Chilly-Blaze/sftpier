use super::{Fonts, Input, Position, State, View, history::Snapshot};
use crate::win::{invalidate, wide};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use windows_sys::Win32::{
    Foundation::*,
    System::{DataExchange::*, Memory::*, Ole::CF_UNICODETEXT},
    UI::{
        Input::KeyboardAndMouse::*,
        WindowsAndMessaging::{GetClientRect, WHEEL_DELTA},
    },
};

pub(super) struct PendingCopy {
    sequence: u32,
    result: Receiver<ClipboardText>,
}

// Own the movable block until Windows accepts it, including when the
// terminal closes or a newer selection supersedes an in-flight copy.
struct ClipboardText(HGLOBAL);

// Only an unlocked, uniquely owned allocation crosses the channel.
unsafe impl Send for ClipboardText {}

impl Drop for ClipboardText {
    fn drop(&mut self) {
        unsafe { GlobalFree(self.0) };
    }
}

impl ClipboardText {
    fn new(length: usize, units: impl Iterator<Item = u16>) -> Option<Self> {
        if length <= 1 {
            return None;
        }
        unsafe {
            let handle = GlobalAlloc(GMEM_MOVEABLE, length.checked_mul(2)?);
            if handle.is_null() {
                return None;
            }
            let text = Self(handle);
            let data = GlobalLock(handle).cast::<u16>();
            if data.is_null() {
                return None;
            }
            for (index, unit) in units.take(length - 1).enumerate() {
                data.add(index).write(unit);
            }
            data.add(length - 1).write(0);
            GlobalUnlock(handle);
            Some(text)
        }
    }

    unsafe fn publish(self, hwnd: HWND) -> bool {
        if OpenClipboard(hwnd) == 0 {
            return false;
        }
        let success =
            EmptyClipboard() != 0 && !SetClipboardData(CF_UNICODETEXT.into(), self.0).is_null();
        if success {
            std::mem::forget(self);
        }
        CloseClipboard();
        success
    }
}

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
            if let Some(search) = &mut self.search {
                search.moved();
            }
            self.viewport.scroll(&mut self.parser, steps as isize * 3);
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

    pub(super) unsafe fn alt_navigation(&mut self, hwnd: HWND, key: u16) -> bool {
        let bytes = match key {
            VK_UP => b"\x1b[1;3A",
            VK_DOWN => b"\x1b[1;3B",
            VK_RIGHT => b"\x1b[1;3C",
            VK_LEFT => b"\x1b[1;3D",
            VK_HOME => b"\x1b[1;3H",
            VK_END => b"\x1b[1;3F",
            VK_DELETE => b"\x1b[3;3~",
            _ => return false,
        };
        self.send(hwnd, bytes.to_vec());
        true
    }

    pub(super) unsafe fn character(&mut self, hwnd: HWND, unit: u16, alt: bool) {
        if !alt && unit == 13 && matches!(self.state, State::Failed(_)) {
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
        let mut bytes = Vec::with_capacity(5);
        if alt {
            bytes.push(0x1b);
        }
        bytes.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
        self.send(hwnd, bytes);
    }

    unsafe fn send(&mut self, hwnd: HWND, data: Vec<u8>) {
        if let Some(shell) = &self.shell
            && matches!(self.state, State::Running(_))
        {
            self.selection = None;
            if let Some(search) = &mut self.search {
                search.moved();
            }
            self.viewport.bottom(&mut self.parser);
            if data == [0x0c] {
                self.viewport.request_clear(self.parser.screen());
            }
            let _ = shell.input.send(Input::Bytes(data));
            invalidate(hwnd);
        }
    }

    pub(super) unsafe fn mouse(&mut self, hwnd: HWND, lp: LPARAM, down: bool) {
        let x = lp as i16 as i32;
        let y = (lp >> 16) as i16 as i32;
        if down || self.drag.is_some() {
            let mut bounds = RECT::default();
            GetClientRect(hwnd, &mut bounds);
            if let Some(bar) = self.scrollbar(&bounds) {
                if down && x >= bar.track.left && (bar.track.top..bar.track.bottom).contains(&y) {
                    self.selection = None;
                    if (bar.thumb.top..bar.thumb.bottom).contains(&y) {
                        self.drag = Some(y - bar.thumb.top);
                        return;
                    }
                    self.drag = Some((bar.thumb.bottom - bar.thumb.top) / 2);
                }
                if let Some(grip) = self.drag {
                    if let Some(search) = &mut self.search {
                        search.moved();
                    }
                    self.viewport.seek(&mut self.parser, bar.position(y - grip));
                    return;
                }
            }
        }
        let pos = self.position(lp);
        if down {
            self.selection = Some((pos, pos));
        } else if let Some((_, end)) = &mut self.selection {
            *end = pos;
        }
    }

    fn position(&self, lp: LPARAM) -> Position {
        let (rows, cols) = self.parser.screen().size();
        let x = lp as i16 as i32 - self.fonts.left;
        let y = (lp >> 16) as i16 as i32 - self.fonts.top;
        let row = (y / self.fonts.height).clamp(0, i32::from(rows.get()) - 1) as u16;
        let mut col = (x / self.fonts.width).clamp(0, i32::from(cols.get()) - 1) as u16;
        if self
            .viewport
            .screen(&self.parser)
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
        let screen = self.viewport.screen(&self.parser);
        let value = screen.contents_between(row, col, end_row, end_col + 1);
        self.pending_copy = None;
        let units = wide(&value.replace('\n', "\r\n"));
        if let Some(text) = ClipboardText::new(units.len(), units.into_iter())
            && text.publish(hwnd)
        {
            self.selection = None;
            invalidate(hwnd);
        }
    }

    pub(super) unsafe fn copy_all(&mut self) {
        if self.pending_copy.is_some() || !matches!(self.state, State::Running(_)) {
            return;
        }
        let snapshot = Snapshot::new(&self.parser);
        let (tx, result) = mpsc::channel();
        self.pending_copy = Some(PendingCopy {
            sequence: GetClipboardSequenceNumber(),
            result,
        });
        std::thread::spawn(move || {
            // Allocate the exact UTF-16 size without a second full copy.
            if let Some(text) = ClipboardText::new(snapshot.unicode().count(), snapshot.unicode()) {
                let _ = tx.send(text);
            }
        });
    }

    pub(super) unsafe fn finish_copy(&mut self, hwnd: HWND) {
        let Some(copy) = &self.pending_copy else {
            return;
        };
        match copy.result.try_recv() {
            Ok(text) if copy.sequence == GetClipboardSequenceNumber() => {
                text.publish(hwnd);
            }
            Err(TryRecvError::Empty) => return,
            _ => {}
        }
        self.pending_copy = None;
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
