use super::{Replies, Viewport};
use crate::terminal::Position;
use std::time::{Duration, Instant};
use vt100::{
    Parser, Screen,
    capture::{basic_formatted_rows, basic_formatted_to_plain},
};

fn plain_len(row: &str) -> usize {
    basic_formatted_to_plain(row).map(str::len).sum()
}

// Stream a literal across colour changes, soft wraps and the archive/live
// boundary. Keep just the requested match, even for very common strings.
#[derive(Default)]
pub(in crate::terminal) struct Search {
    query: String,
    fallback: Vec<usize>,
    matched: usize,
    next: usize,
    target: usize,
    refresh: Option<Instant>,
    locate: bool,
    hit: Option<(usize, usize)>,
    pub count: usize,
    pub index: usize,
    pub scanning: bool,
    pub highlight: Option<(Position, Position)>,
}

impl Search {
    pub fn empty(&self) -> bool {
        self.query.is_empty()
    }

    pub fn new(query: String, parser: &Parser<Replies>) -> Self {
        let pattern = query.as_bytes();
        let mut fallback = vec![0; pattern.len()];
        for i in 1..pattern.len() {
            let mut n = fallback[i - 1];
            while n > 0 && pattern[n] != pattern[i] {
                n = fallback[n - 1];
            }
            fallback[i] = n + usize::from(pattern[n] == pattern[i]);
        }
        let mut search = Self {
            query,
            fallback,
            ..Self::default()
        };
        search.restart(parser, usize::MAX);
        search
    }

    pub fn restart(&mut self, parser: &Parser<Replies>, target: usize) {
        let history = &parser.callbacks().history;
        self.next = history.tail - history.rows.len();
        self.target = target;
        self.refresh = None;
        self.locate = true;
        self.hit = None;
        self.highlight = None;
        self.matched = 0;
        self.count = 0;
        self.scanning = !self.query.is_empty();
    }

    pub fn output(&mut self, screen: &Screen) {
        if !self.empty() {
            // Coalesce bursts of output and refresh counts without jumping
            // to a different page while the user reads earlier history.
            self.refresh = Some(Instant::now() + Duration::from_millis(250));
            if screen.scrollback() == 0 {
                self.highlight = None;
            }
        }
    }

    pub fn moved(&mut self) {
        self.locate = false;
        self.highlight = None;
    }

    fn consume(&mut self, row: &str) {
        let pattern = self.query.as_bytes();
        for (i, byte) in basic_formatted_to_plain(row)
            .flat_map(str::bytes)
            .enumerate()
        {
            while self.matched > 0 && pattern[self.matched] != byte {
                self.matched = self.fallback[self.matched - 1];
            }
            self.matched += usize::from(pattern[self.matched] == byte);
            if self.matched == pattern.len() {
                if self.count <= self.target {
                    self.hit = Some((self.next, i + 1));
                    self.index = self.count;
                }
                self.count += 1;
                self.matched = self.fallback[self.matched - 1];
            }
        }
    }

    // Yield to input and SSH output between short batches. Absolute row
    // numbers stay stable when fresh output evicts the oldest rows.
    pub fn step(&mut self, view: &mut Viewport, parser: &mut Parser<Replies>) -> bool {
        if !self.scanning {
            if !self.refresh.is_some_and(|at| Instant::now() >= at) {
                return false;
            }
            let highlight = self.highlight;
            self.restart(parser, self.index);
            self.locate = false;
            self.highlight = highlight;
        }
        let screen = parser.screen();
        let history = &parser.callbacks().history;
        let head = history.tail - history.rows.len();
        if !screen.alternate_screen() {
            let start = Instant::now();
            self.next = self.next.max(head);
            while self.next < history.tail {
                self.consume(&history.rows[self.next - head]);
                self.next += 1;
                if self.next.is_multiple_of(256) && start.elapsed() >= Duration::from_millis(4) {
                    return false;
                }
            }
        }
        self.next = history.tail;
        let live = history.capture(screen);
        self.consume(&live);
        self.scanning = false;
        if self.hit.is_none() {
            self.highlight = None;
        } else if self.locate
            && let Some((end_row, end)) = self.hit
        {
            self.highlight = view.reveal(parser, &live, end_row, end, self.query.len());
        }
        true
    }
}

impl Viewport {
    fn reveal(
        &mut self,
        parser: &mut Parser<Replies>,
        live: &str,
        end_row: usize,
        mut end: usize,
        length: usize,
    ) -> Option<(Position, Position)> {
        let history = &parser.callbacks().history;
        let mut row = end_row.checked_sub(history.tail - history.rows.len())?;
        // Recover the start byte only for the chosen result.
        while end < length {
            row = row.checked_sub(1)?;
            end += plain_len(&history.rows[row]);
        }
        let mut byte = end - length;
        let cols = parser.screen().size().1.get();
        let mut y = 0;
        if row < history.rows.len() {
            let start = history.group_start(row + 1);
            for line in history.rows.range(start..row) {
                byte += plain_len(line);
            }
            let mut group = String::new();
            history.group(start, &mut group);
            self.offset = history.rows.len() - start;
            self.skip = wrapped_row(&group, cols, &mut byte);
            self.render(parser);
        } else {
            let mut line_number = 0;
            for line in live.split('\n') {
                let len = plain_len(line);
                if byte <= len {
                    line_number += wrapped_row(line, cols, &mut byte);
                    break;
                }
                byte -= len + 1;
                line_number += basic_formatted_rows(line, cols).count();
            }
            let native = history.native_len(parser.screen());
            y = line_number.saturating_sub(native) as u16;
            self.seek(parser, row + line_number);
        }
        cells(self.screen(parser), y, byte, length)
    }
}

fn wrapped_row(line: &str, cols: u16, byte: &mut usize) -> usize {
    for (index, part) in basic_formatted_rows(line, cols).enumerate() {
        let len = plain_len(part);
        if *byte < len {
            return index;
        }
        *byte -= len;
    }
    0
}

fn cells(screen: &Screen, y: u16, byte: usize, length: usize) -> Option<(Position, Position)> {
    let (rows, cols) = screen.size();
    let mut offset = 0;
    let mut start = None;
    for row in y..rows.get() {
        for col in 0..cols.get() {
            let cell = screen.cell(row, col)?;
            if cell.is_wide_continuation() {
                continue;
            }
            offset += cell.contents().len().max(1);
            if offset > byte {
                start.get_or_insert((row, col));
            }
            if offset >= byte + length {
                return Some((start?, (row, col)));
            }
        }
    }
    Some((start?, (rows.get() - 1, cols.get() - 1)))
}
