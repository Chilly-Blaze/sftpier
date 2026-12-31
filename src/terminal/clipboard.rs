//! Clipboard access stays on the UI thread. Only conversion of a large
//! immutable history snapshot runs on a worker.
use super::{View, history::Snapshot};
use crate::win::{
    invalidate,
    memory::{Global, with_lock},
    wide,
};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use windows_sys::Win32::{
    Foundation::*,
    System::{DataExchange::*, Memory::GlobalSize, Ole::CF_UNICODETEXT},
};

pub(super) struct PendingCopy {
    sequence: u32,
    result: Receiver<ClipboardText>,
}

struct Clipboard;
impl Clipboard {
    unsafe fn open(hwnd: HWND) -> Option<Self> {
        if OpenClipboard(hwnd) != 0 {
            Some(Self)
        } else {
            None
        }
    }

    unsafe fn text(&self) -> Option<String> {
        let handle = GetClipboardData(CF_UNICODETEXT.into());
        if handle.is_null() {
            return None;
        }
        with_lock(handle, |data| {
            let units = std::slice::from_raw_parts(data.cast::<u16>(), GlobalSize(handle) / 2);
            let end = units.iter().position(|&c| c == 0).unwrap_or(units.len());
            String::from_utf16_lossy(&units[..end])
        })
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

struct ClipboardText(Global);
impl ClipboardText {
    fn new(length: usize, units: impl Iterator<Item = u16>) -> Option<Self> {
        if length <= 1 {
            return None;
        }
        Global::new(length.checked_mul(2)?, |data| unsafe {
            // GHND zero-fills the final NUL and any unused space.
            let output = std::slice::from_raw_parts_mut(data.cast::<u16>(), length - 1);
            for (unit, value) in output.iter_mut().zip(units) {
                *unit = value;
            }
        })
        .map(Self)
    }

    unsafe fn publish(self, hwnd: HWND) -> bool {
        let Some(_clipboard) = Clipboard::open(hwnd) else {
            return false;
        };
        if EmptyClipboard() == 0
            || SetClipboardData(CF_UNICODETEXT.into(), self.0.handle()).is_null()
        {
            return false;
        }
        self.0.into_raw();
        true
    }
}

fn paste_bytes(value: &str, bracketed: bool) -> Option<Vec<u8>> {
    let text = value
        .replace("\r\n", "\r")
        .replace('\n', "\r")
        .replace('\x1b', "");
    if text.is_empty() {
        return None;
    }
    let text = if bracketed {
        format!("\x1b[200~{text}\x1b[201~")
    } else {
        text
    };
    Some(text.into_bytes())
}

impl View {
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
        if self.pending_copy.is_some() || self.state.running().is_none() {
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
        if self.state.running().is_none() {
            return;
        }
        let Some(text) = Clipboard::open(hwnd).and_then(|c| c.text()) else {
            return;
        };
        if let Some(bytes) = paste_bytes(&text, self.parser.screen().bracketed_paste()) {
            self.send(hwnd, bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_normalizes_enter_and_strips_embedded_escape_bytes() {
        let text = "a\r\nb\nc\x1b[201~";
        assert_eq!(paste_bytes(text, false).unwrap(), b"a\rb\rc[201~");
        assert_eq!(
            paste_bytes(text, true).unwrap(),
            b"\x1b[200~a\rb\rc[201~\x1b[201~"
        );
        assert!(paste_bytes("\x1b", true).is_none());
    }

    #[test]
    fn unicode_copy_owns_a_terminated_block_without_opening_the_system_clipboard() {
        assert!(ClipboardText::new(1, [0].into_iter()).is_none());
        let expected = wide("项目📁");
        let text = ClipboardText::new(expected.len(), expected.iter().copied()).unwrap();
        unsafe {
            with_lock(text.0.handle(), |p| {
                assert_eq!(
                    std::slice::from_raw_parts(p.cast::<u16>(), expected.len()),
                    expected
                );
            })
            .unwrap();
        }
    }
}
