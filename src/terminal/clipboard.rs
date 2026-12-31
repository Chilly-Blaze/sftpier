//! Clipboard access stays on the UI thread. Only conversion of a large
//! immutable history snapshot runs on a worker.
use super::{View, history::Snapshot};
use crate::win::{
    clipboard::{self, ClipboardText},
    invalidate,
};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use windows_sys::Win32::{Foundation::HWND, System::DataExchange::GetClipboardSequenceNumber};

pub(super) struct PendingCopy {
    sequence: u32,
    result: Receiver<ClipboardText>,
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
        if clipboard::write(hwnd, &value.replace('\n', "\r\n")) {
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
        let Some(text) = clipboard::read(hwnd) else {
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
}
