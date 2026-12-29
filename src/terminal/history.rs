//! Keep a small editable vt100 grid and archive displaced rows as UTF-8 + SGR.
//! Each archived row starts with default attributes and ends in LF only for a
//! hard break. Snapshots share immutable rows with the clipboard worker.
use super::{Replies, Size, resize_screen};
use std::{collections::VecDeque, num::NonZeroU16, sync::Arc};
use vt100::{
    Parser, Screen,
    capture::{
        BasicFormattedCaptureRange, RowContents, basic_formatted_rows, basic_formatted_to_plain,
    },
};

const HISTORY: usize = 100_000;
pub(super) const HOT_ROWS: usize = 64;
// Bound the work even for a server streaming a single unterminated line.
const GROUP: usize = 64;

pub(super) struct History {
    rows: VecDeque<Arc<str>>,
    scratch: String,
    blank: Screen,
    // Absolute position of the next archived row, including evicted rows.
    tail: usize,
}

impl Default for History {
    fn default() -> Self {
        Self {
            rows: VecDeque::new(),
            scratch: String::new(),
            blank: Parser::new(NonZeroU16::MIN, NonZeroU16::MIN, 0)
                .screen()
                .clone(),
            tail: 0,
        }
    }
}

impl History {
    pub fn push(&mut self, row: RowContents<'_>) {
        let mut state = Default::default();
        self.scratch.clear();
        row.write_formatted_basic(&mut self.scratch, &mut state)
            .unwrap();
        // vt100 defers a hard newline until the next captured row. An empty
        // one-cell screen flushes just that separator without adding text.
        self.blank
            .write_contents_formatted_basic(
                &mut self.scratch,
                BasicFormattedCaptureRange::Full(&mut state),
            )
            .unwrap();
        if self.rows.len() == HISTORY - HOT_ROWS {
            self.rows.pop_front();
        }
        self.rows.push_back(Arc::from(self.scratch.as_str()));
        self.tail += 1;
    }

    fn boundary(&self, index: usize) -> bool {
        index == 0
            || index == self.rows.len()
            || self.rows[index - 1].ends_with('\n')
            || ((self.tail - (self.rows.len() - index)).is_multiple_of(GROUP)
                && index >= GROUP
                && self
                    .rows
                    .range(index - GROUP..index)
                    .all(|row| !row.ends_with('\n')))
    }

    fn group_start(&self, end: usize) -> usize {
        let mut start = end - 1;
        while !self.boundary(start) {
            start -= 1;
        }
        start
    }

    fn group(&self, start: usize, text: &mut String) -> usize {
        text.clear();
        let mut end = start;
        loop {
            let row = &self.rows[end];
            text.push_str(row.trim_end_matches('\n'));
            text.push_str("\x1b[0m");
            end += 1;
            if self.boundary(end) {
                return end;
            }
        }
    }

    pub fn take_tail(&mut self, count: usize) -> String {
        let start = self.group_start(self.rows.len().saturating_sub(count) + 1);
        self.tail -= self.rows.len() - start;
        let mut text = String::new();
        for row in self.rows.drain(start..) {
            text.push_str(&row);
            text.push_str("\x1b[0m");
        }
        text.replace('\n', "\r\n")
    }
}

pub(super) fn capture(screen: &Screen) -> String {
    let mut text = String::new();
    screen
        .write_contents_formatted_basic(
            &mut text,
            BasicFormattedCaptureRange::Full(&mut Default::default()),
        )
        .unwrap();
    text
}

pub(super) struct Snapshot {
    rows: VecDeque<Arc<str>>,
    live: String,
}

impl Snapshot {
    pub fn new(parser: &Parser<Replies>) -> Self {
        let screen = parser.screen();
        Self {
            rows: if screen.alternate_screen() {
                VecDeque::new()
            } else {
                parser.callbacks().history.rows.clone()
            },
            live: capture(screen),
        }
    }

    pub fn unicode(&self) -> impl Iterator<Item = u16> + '_ {
        self.rows
            .iter()
            .map(AsRef::as_ref)
            .chain([self.live.trim_end_matches('\n')])
            .flat_map(basic_formatted_to_plain)
            .flat_map(str::encode_utf16)
            .flat_map(|unit| (unit == 10).then_some(13).into_iter().chain([unit]))
            .chain([0])
    }
}

// The anchor counts stored rows back from the live screen. After zooming,
// one logical line can occupy a different number of display rows (skip).
#[derive(Default)]
pub(super) struct Viewport {
    offset: usize,
    skip: usize,
    page: Option<Parser>,
}

impl Viewport {
    pub fn screen<'a>(&'a self, parser: &'a Parser<Replies>) -> &'a Screen {
        self.page.as_ref().map_or(parser.screen(), Parser::screen)
    }

    pub fn bottom(&mut self, parser: &mut Parser<Replies>) {
        *self = Self::default();
        parser.screen_mut().set_scrollback(0);
    }

    pub fn process(&mut self, parser: &mut Parser<Replies>, bytes: &[u8]) {
        let old = parser.screen();
        let scroll = old.scrollback();
        let available = old.scrollback_len() - scroll;
        let before = parser.callbacks().history.tail;
        // CSI 3 J and RIS clear the native history. Observe their effect at
        // the final byte, even if more text follows in the same SSH packet.
        for part in bytes.split_inclusive(|b| matches!(b, b'J' | b'c')) {
            let had_history = parser.screen().scrollback_len() != 0;
            parser.process(part);
            let screen = parser.screen();
            if had_history && !screen.alternate_screen() && screen.scrollback_len() == 0 {
                parser.callbacks_mut().history.rows.clear();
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

    pub fn scroll(&mut self, parser: &mut Parser<Replies>, delta: isize) {
        let (screen, callbacks) = parser.screen_and_callbacks_mut();
        if screen.alternate_screen() {
            return;
        }
        let history = &callbacks.history;
        let native = screen.scrollback_len();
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
            screen.set_scrollback(native.saturating_add_signed(lines));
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
        let mut page = Parser::new(rows, cols, 0);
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
