//! SSH packets can split a control sequence or a UTF-8 scalar at any byte.
//! Resize and local playback never replace the live decoder.
use super::{HOT_ROWS, History, Size};

// Some shells (in particular Windows OpenSSH) wait for a cursor report
// before drawing the prompt. Generate it from the parsed screen, even if the
// request is split across SSH packets.
#[derive(Default)]
pub(in crate::terminal) struct Replies {
    pub(super) replay: bool,
    pub(in crate::terminal) bytes: Vec<u8>,
    pub(super) history: History,
}

impl vt100::Callbacks for Replies {
    fn on_scroll(&mut self, row: vt100::capture::RowContents<'_>, alternate: bool) {
        if !self.replay && !alternate {
            self.history.push(row);
        }
    }

    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        first: Option<u8>,
        second: Option<u8>,
        params: &[&[u16]],
        command: char,
    ) {
        use std::io::Write;
        if self.replay || first.is_some() || second.is_some() {
            return;
        }
        match (command, params) {
            ('n', [[6]]) => {
                let (row, col) = screen.cursor_position();
                let _ = write!(
                    self.bytes,
                    "\x1b[{};{}R",
                    row + 1,
                    (col + 1).min(screen.size().1.get())
                );
            }
            ('n', [[5]]) => self.bytes.extend_from_slice(b"\x1b[0n"),
            ('c', [] | [[0]]) => self.bytes.extend_from_slice(b"\x1b[?1;2c"),
            _ => {}
        }
    }
}

// vt100 normally truncates each row when a pane gets narrower. Rewrap shell
// output from logical lines (including scrollback) instead. Programs drawing
// a fixed grid or using the alternate screen redraw on SSH window-change.
pub(super) fn resize_screen(parser: &mut vt100::Parser<Replies>, size: Size) {
    let (screen, callbacks) = parser.screen_and_callbacks_mut();
    let (rows, cols) = screen.size();
    if screen.alternate_screen() || (size.cols == cols && size.rows <= rows) {
        callbacks.history.prepare_growth(screen, size.rows);
        parser.set_size(size.rows, size.cols);
        return;
    }

    let scrollback = screen.scrollback();
    screen.set_scrollback(0);
    let (row, col) = screen.cursor_position();
    let contents = callbacks.history.capture(screen);
    let blank_lines = "\n".repeat(usize::from(rows.get() - row - 1));
    let Some(lines) = contents.strip_suffix(&blank_lines) else {
        callbacks.history.prepare_growth(screen, size.rows);
        parser.set_size(size.rows, size.cols);
        return;
    };

    let end = (0..cols.get())
        .rev()
        .find(|&c| {
            screen
                .cell(row, c)
                .is_some_and(|cell| cell.has_contents() || cell.is_wide_continuation())
        })
        .map_or(0, |c| c + 1);
    let attrs = screen.attributes_formatted();
    // Use a separate decoder so an incomplete escape or UTF-8 sequence
    // waiting for the next network packet survives the resize.
    let mut redraw = vt100::Parser::new_with_callbacks(
        std::num::NonZeroU16::MIN,
        std::num::NonZeroU16::MIN,
        0,
        Replies::default(),
    );
    let prefix = callbacks
        .history
        .take_tail(usize::from(size.rows.get()) + HOT_ROWS);
    std::mem::swap(screen, redraw.screen_mut());
    std::mem::swap(callbacks, redraw.callbacks_mut());
    redraw.screen_mut().set_size(size.rows, size.cols);
    redraw.screen_mut().clear_scrollback();
    redraw.process(b"\x1b[0m\x1b[H\x1b[2J");
    redraw.process(prefix.as_bytes());
    redraw.process(lines.replace('\n', "\r\n").as_bytes());
    redraw.process(attrs.as_bytes());
    if col > end {
        redraw.process(&vec![b' '; usize::from(col - end)]);
    } else if col < end {
        let (y, x) = redraw.screen().cursor_position();
        let width = u32::from(size.cols.get());
        let offset = (u32::from(y) * width + u32::from(x)).saturating_sub(u32::from(end - col));
        redraw.process(format!("\x1b[{};{}H", offset / width + 1, offset % width + 1).as_bytes());
    }
    std::mem::swap(screen, redraw.screen_mut());
    std::mem::swap(callbacks, redraw.callbacks_mut());
    screen.set_scrollback(scrollback);
}
