//! Keep a small editable vt100 grid and archive displaced rows as UTF-8 + SGR.
//! Each archived row starts with default attributes and ends in LF only for a
//! hard break. Snapshots share immutable rows with the clipboard worker.
use super::{HOT_ROWS, Replies};
use std::{collections::VecDeque, num::NonZeroU16, sync::Arc};
use vt100::{
    Parser, Screen,
    capture::{
        BasicFormattedCaptureRange, RowContents, basic_formatted_rows, basic_formatted_to_plain,
    },
};

const HISTORY: usize = 100_000;
// Bound the work even for a server streaming a single unterminated line.
const GROUP: usize = 64;
const RESET_ATTRS: &str = "\x1b[0m";

// Use the live parser type for local replays too, with history and device
// replies disabled. This keeps just one copy of the VT state machine.
pub(super) fn replay(rows: NonZeroU16, cols: NonZeroU16) -> Parser<Replies> {
    Parser::new_with_callbacks(
        rows,
        cols,
        0,
        Replies {
            replay: true,
            ..Default::default()
        },
    )
}

#[derive(Default)]
pub(super) struct History {
    pub(super) rows: VecDeque<Arc<str>>,
    scratch: String,
    blank: Option<Screen>,
    // Absolute position of the next archived row, including evicted rows.
    pub(super) tail: usize,
    // vt100 can only clear its entire scrollback. Ignore a trimmed prefix
    // until these rows are evicted or the grid is reflowed.
    pub(super) discard: usize,
}

impl History {
    pub fn push(&mut self, row: RowContents<'_>) {
        if self.discard != 0 {
            self.discard -= 1;
            return;
        }
        let mut state = Default::default();
        self.scratch.clear();
        row.write_formatted_basic(&mut self.scratch, &mut state)
            .unwrap();
        // vt100 defers a hard newline until the next captured row. An empty
        // one-cell screen flushes just that separator without adding text.
        self.blank
            .get_or_insert_with(|| replay(NonZeroU16::MIN, NonZeroU16::MIN).screen().clone())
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

    pub(super) fn group_start(&self, end: usize) -> usize {
        let mut start = end - 1;
        while !self.boundary(start) {
            start -= 1;
        }
        start
    }

    pub(super) fn group(&self, start: usize, text: &mut String) -> usize {
        text.clear();
        let mut end = start;
        loop {
            let row = &self.rows[end];
            text.push_str(row.trim_end_matches('\n'));
            text.push_str(RESET_ATTRS);
            end += 1;
            if self.boundary(end) {
                return end;
            }
        }
    }

    pub(super) fn trim_wrapped(&mut self, skip: usize, cols: NonZeroU16) {
        // Match render's wrapping, including the resets inserted by group().
        // Only the first retained storage row can need a new initial colour.
        let mut group = String::new();
        self.group(0, &mut group);
        let mut cut: usize = basic_formatted_rows(&group, cols.get())
            .take(skip)
            .map(str::len)
            .sum();
        while let Some(row) = self.rows.front_mut() {
            let len = row.len() + RESET_ATTRS.len();
            if cut < len {
                if cut != 0 {
                    let mut attrs = replay(NonZeroU16::MIN, cols);
                    attrs.process(&row.as_bytes()[..cut]);
                    *row = Arc::from(attrs.screen().attributes_formatted() + &row[cut..]);
                }
                break;
            }
            self.rows.pop_front();
            cut -= len;
        }
    }

    pub(super) fn native_len(&self, screen: &Screen) -> usize {
        screen.scrollback_len().saturating_sub(self.discard)
    }

    // Growing a vt100 grid pulls scrollback into the display. Stop at the
    // trim boundary before growing any further, even behind a full-screen app.
    fn pull_retained(&self, screen: &mut Screen, limit: NonZeroU16) -> bool {
        let (rows, cols) = screen.size();
        let end = rows.saturating_add(self.native_len(screen) as u16);
        if end > limit {
            return false;
        }
        screen.set_size(end, cols);
        screen.clear_scrollback();
        true
    }

    pub fn prepare_growth(&mut self, screen: &mut Screen, rows: NonZeroU16) {
        if self.discard == 0 || rows <= screen.size().0 {
            return;
        }
        if !screen.alternate_screen() {
            if self.pull_retained(screen, rows) {
                self.discard = 0;
            }
            return;
        }
        // DEC mode 47 switches grids without clearing either one. Keep these
        // local sequences out of the live decoder's partial SSH input.
        let mut local = replay(NonZeroU16::MIN, NonZeroU16::MIN);
        std::mem::swap(screen, local.screen_mut());
        local.process(b"\x1b[?47l");
        if self.pull_retained(local.screen_mut(), rows) {
            self.discard = 0;
        }
        local.process(b"\x1b[?47h");
        std::mem::swap(screen, local.screen_mut());
    }

    pub fn capture(&self, screen: &Screen) -> String {
        if self.discard == 0 || screen.alternate_screen() {
            return capture(screen);
        }
        let mut retained = screen.clone();
        self.pull_retained(&mut retained, NonZeroU16::MAX);
        capture(&retained)
    }

    pub fn take_tail(&mut self, count: usize) -> String {
        // The reflow replaces native scrollback from the filtered capture.
        self.discard = 0;
        let start = self.group_start(self.rows.len().saturating_sub(count) + 1);
        self.tail -= self.rows.len() - start;
        let mut text = String::new();
        for row in self.rows.drain(start..) {
            text.push_str(&row);
            text.push_str(RESET_ATTRS);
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

pub(in crate::terminal) struct Snapshot {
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
            live: parser.callbacks().history.capture(screen),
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

#[test]
fn replay_does_not_record_history_or_reply_to_device_queries() {
    let mut parser = replay(NonZeroU16::MIN, NonZeroU16::MIN);
    parser.process(b"a\r\nb\x1b[6n");
    assert_eq!(parser.screen().contents(), "b");
    assert_eq!(parser.callbacks().history.tail, 0);
    assert!(parser.callbacks().bytes.is_empty());
}
