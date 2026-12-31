//! Map the live screen and compact archive into a scrollable viewport.
//! The anchor follows the same text while new rows arrive or a pane resizes.
mod archive;
mod decoder;
mod search;

use super::Size;
pub(super) use archive::Snapshot;
use archive::{History, capture, replay};
pub(super) use decoder::Replies;
use decoder::resize_screen;
pub(super) use search::Search;
use vt100::{Parser, Screen, capture::basic_formatted_rows};

const HOT_ROWS: usize = 64;

/// All live views use the same scrollback budget and callback policy.
pub(super) fn live(size: Size) -> Parser<Replies> {
    Parser::new_with_callbacks(size.rows, size.cols, HOT_ROWS, Replies::default())
}

// The anchor counts stored rows back from the live screen. After zooming,
// one logical line can occupy a different number of display rows (skip).
#[derive(Default)]
pub(super) struct Viewport {
    offset: usize,
    skip: usize,
    page: Option<Parser<Replies>>,
    clear: Option<ClearRequest>,
}

// Readline normally homes the cursor before erasing the display. Remember
// where the input started, but wait for the remote erase before scrolling.
struct ClearRequest {
    rows: u16,
    prefix: [u8; 3],
}

impl ClearRequest {
    fn process(&mut self, parser: &mut Parser<Replies>, part: &[u8]) -> bool {
        // Keep only the last three bytes before J across SSH packet boundaries.
        let body = part.strip_suffix(b"J").unwrap_or(part);
        let count = body.len().min(self.prefix.len());
        self.prefix.rotate_left(count);
        self.prefix[3 - count..].copy_from_slice(&body[body.len() - count..]);
        parser.process(body);
        if parser.screen().alternate_screen() || body.contains(&b'\n') {
            parser.process(&part[body.len()..]);
            return true;
        }
        if body.len() == part.len() {
            return false;
        }
        let from_home = parser.screen().cursor_position() == (0, 0)
            && (self.prefix.ends_with(b"\x1b[") || self.prefix == *b"\x1b[0");
        if self.prefix == *b"\x1b[2" || from_home {
            // ESC cancels the incomplete ED. Scroll the completed rows into
            // vt100's normal history, then erase while preserving the cursor.
            parser.process(format!("\x1b[{}S\x1b[2J", self.rows).as_bytes());
        } else {
            parser.process(b"J");
        }
        true
    }
}

impl Viewport {
    pub fn screen<'a>(&'a self, parser: &'a Parser<Replies>) -> &'a Screen {
        self.page.as_ref().map_or(parser.screen(), Parser::screen)
    }

    pub fn bottom(&mut self, parser: &mut Parser<Replies>) {
        // Further typing can arrive before the SSH reply to Ctrl+L.
        self.offset = 0;
        self.skip = 0;
        self.page = None;
        parser.screen_mut().set_scrollback(0);
    }

    pub fn request_clear(&mut self, screen: &Screen) {
        if screen.alternate_screen() || self.clear.is_some() {
            return;
        }
        let mut rows = screen.cursor_position().0;
        while rows > 0 && screen.row_wrapped(rows - 1) {
            rows -= 1;
        }
        if rows > 0 {
            self.clear = Some(ClearRequest {
                rows,
                prefix: [0; 3],
            });
        }
    }

    pub fn trim(&mut self, parser: &mut Parser<Replies>) {
        let (screen, callbacks) = parser.screen_and_callbacks_mut();
        if screen.alternate_screen() {
            return;
        }
        let history = &mut callbacks.history;
        history.rows.drain(..history.rows.len() - self.offset);
        if self.offset == 0 {
            if screen.scrollback() == 0 {
                screen.clear_scrollback();
            }
            history.discard = screen.scrollback_len() - screen.scrollback();
        } else if self.skip != 0 {
            history.trim_wrapped(self.skip, screen.size().1);
            self.offset = history.rows.len();
            self.skip = 0;
        }
    }

    pub fn process(&mut self, parser: &mut Parser<Replies>, bytes: &[u8]) {
        let old = parser.screen();
        let scroll = old.scrollback();
        let available = parser.callbacks().history.native_len(old) - scroll;
        let before = parser.callbacks().history.tail;
        // CSI 3 J and RIS clear the native history. Observe their effect at
        // the final byte, even if more text follows in the same SSH packet.
        for part in bytes.split_inclusive(|b| matches!(b, b'J' | b'c')) {
            let had_history =
                parser.screen().scrollback_len() != 0 || parser.callbacks().history.discard != 0;
            if let Some(clear) = &mut self.clear {
                if clear.process(parser, part) {
                    self.clear = None;
                }
            } else {
                parser.process(part);
            }
            let screen = parser.screen();
            if had_history && !screen.alternate_screen() && screen.scrollback_len() == 0 {
                let history = &mut parser.callbacks_mut().history;
                history.rows.clear();
                history.discard = 0;
                *self = Self::default();
            } else if screen.alternate_screen() {
                *self = Self::default();
            }
        }
        if scroll == 0 || parser.screen().scrollback() == 0 {
            return;
        }
        // Keep the same text in view as new output pushes it out of the grid.
        let history = &parser.callbacks().history;
        let displaced = (history.tail - before).saturating_sub(available);
        if displaced != 0 {
            let redraw = self.offset == 0 || self.offset + displaced > history.rows.len();
            self.offset = (self.offset + displaced).min(history.rows.len());
            if redraw {
                self.skip = 0;
                self.render(parser);
            }
        }
    }

    pub fn resize(&mut self, parser: &mut Parser<Replies>, size: Size) {
        // A narrower grid may evict old rows even without new SSH data.
        // Keep an absolute anchor so that the page does not jump with them.
        let anchor = parser.callbacks().history.tail - self.offset;
        resize_screen(parser, size);
        if self.offset != 0 {
            let history = &parser.callbacks().history;
            self.offset = history.tail.saturating_sub(anchor).min(history.rows.len());
            self.skip = 0;
            self.render(parser);
        }
    }

    // Use storage rows as the scrollbar scale. Only the group under the
    // thumb needs reflow, even when jumping across the entire archive.
    pub fn range(&self, parser: &Parser<Replies>) -> (usize, usize) {
        let screen = parser.screen();
        if screen.alternate_screen() {
            return (0, 0);
        }
        let history = &parser.callbacks().history;
        let len = history.rows.len();
        let max = len + history.native_len(screen);
        let mut top = len - self.offset;
        if self.offset == 0 {
            top = max - screen.scrollback();
        } else if self.skip != 0 {
            let mut group = String::new();
            let end = history.group(top, &mut group);
            let height = basic_formatted_rows(&group, screen.size().1.get()).count();
            top += self.skip * (end - top) / height;
        }
        (top, max)
    }

    pub fn seek(&mut self, parser: &mut Parser<Replies>, top: usize) {
        let (screen, callbacks) = parser.screen_and_callbacks_mut();
        if screen.alternate_screen() {
            return;
        }
        let history = &callbacks.history;
        let len = history.rows.len();
        if top >= len {
            self.offset = 0;
            self.skip = 0;
            self.page = None;
            screen.set_scrollback(history.native_len(screen).saturating_sub(top - len));
            return;
        }
        let start = history.group_start(top + 1);
        self.offset = len - start;
        self.skip = 0;
        if top != start {
            let mut group = String::new();
            let end = history.group(start, &mut group);
            let height = basic_formatted_rows(&group, screen.size().1.get()).count();
            self.skip = (top - start) * height / (end - start);
        }
        self.render(parser);
    }

    pub fn scroll(&mut self, parser: &mut Parser<Replies>, delta: isize) {
        let (screen, callbacks) = parser.screen_and_callbacks_mut();
        if screen.alternate_screen() {
            return;
        }
        let history = &callbacks.history;
        let native = history.native_len(screen);
        let len = history.rows.len();
        let cols = screen.size().1.get();
        let mut lines = delta + screen.scrollback() as isize - native as isize - self.skip as isize;
        let mut group = String::new();
        self.skip = 0;
        while lines > 0 && self.offset < len {
            let start = history.group_start(len - self.offset);
            self.offset = len - start;
            history.group(start, &mut group);
            lines -= basic_formatted_rows(&group, cols).count() as isize;
        }
        while lines < 0 && self.offset != 0 {
            let end = history.group(len - self.offset, &mut group);
            let height = basic_formatted_rows(&group, cols).count() as isize;
            if -lines < height {
                self.skip = (-lines) as usize;
                break;
            }
            self.offset = len - end;
            lines += height;
        }
        if self.offset == 0 {
            screen.set_scrollback(native.saturating_add_signed(lines.min(0)));
            self.page = None;
        } else {
            self.render(parser);
        }
    }

    fn render(&mut self, parser: &mut Parser<Replies>) {
        self.page = None;
        if self.offset == 0 {
            return;
        }
        let (screen, callbacks) = parser.screen_and_callbacks_mut();
        screen.set_scrollback(screen.scrollback_len());
        let history = &callbacks.history;
        let (rows, cols) = screen.size();
        let mut page = replay(rows, cols);
        let mut start = history.rows.len() - self.offset;
        // The temporary parser discards the first 'skip' rows as the page
        // fills, preserving colour changes inside a soft-wrapped line.
        let mut remaining = usize::from(rows.get()) + self.skip;
        let mut append = |line: &str| {
            for row in basic_formatted_rows(line, cols.get()) {
                page.process(row.as_bytes());
                remaining -= 1;
                if remaining == 0 {
                    return true;
                }
            }
            page.process(b"\r\n");
            false
        };
        let mut group = String::new();
        while start < history.rows.len() {
            start = history.group(start, &mut group);
            if append(&group) {
                self.page = Some(page);
                return;
            }
        }
        for line in capture(screen).split('\n') {
            if append(line) {
                break;
            }
        }
        self.page = Some(page);
    }
}

#[cfg(test)]
mod tests;
