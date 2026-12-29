//! A native child window owns one remote PTY, including while hidden.
#![allow(unsafe_op_in_unsafe_fn)]

mod dock;
mod history;
mod input;
mod paint;
mod shell;

pub(crate) use dock::Dock;
pub(crate) use paint::draw_button;

use crate::{config::Profile, win::*};
use history::{HOT_ROWS, History, Viewport};
use paint::Fonts;
use shell::{Input, Output, Shell, Size};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::mpsc::TryRecvError,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

pub const OPEN: u16 = 135;
pub const VIEW: u16 = 136;
pub const RIGHT: u16 = 137;
pub const BOTTOM: u16 = 138;
pub const HIDE: u16 = 139;
const COPY_ALL: u16 = 140;
const TRIM: u16 = 141;
const RESET: u16 = 142;
const BUTTONS: [(u16, &str); 6] = [
    (COPY_ALL, "复制全部输出"),
    (TRIM, "清除可见区域上方的历史"),
    (RESET, "重置终端"),
    (RIGHT, "停靠在右侧"),
    (BOTTOM, "停靠在下方"),
    (HIDE, "隐藏终端"),
];

type Position = (u16, u16);
const RESTART_DELAY: Duration = Duration::from_millis(500);
const MK_CONTROL: WPARAM = 0x0008;

enum State {
    Starting,
    Running(Instant),
    Restart(Instant),
    Failed(String),
}

// Some shells (in particular Windows OpenSSH) wait for a cursor report
// before drawing the prompt. Generate it from the parsed screen, even if the
// request is split across SSH packets.
#[derive(Default)]
struct Replies {
    bytes: Vec<u8>,
    history: History,
}

impl vt100::Callbacks for Replies {
    fn on_scroll(&mut self, row: vt100::capture::RowContents<'_>, alternate: bool) {
        if !alternate {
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
        if first.is_some() || second.is_some() {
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
fn resize_screen(parser: &mut vt100::Parser<Replies>, size: Size) {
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

struct View {
    profile: Profile,
    base: PathBuf,
    state: State,
    shell: Option<Shell>,
    parser: vt100::Parser<Replies>,
    viewport: Viewport,
    pending_copy: Option<input::PendingCopy>,
    fonts: Fonts,
    high_surrogate: Option<u16>,
    selection: Option<(Position, Position)>,
    drag: Option<i32>,
    wheel_delta: i32,
    restart_delay: Duration,
}

impl View {
    unsafe fn new(hwnd: HWND, profile: &Profile, base: &Path) -> Self {
        for (id, caption) in BUTTONS {
            button(hwnd, id, caption);
        }
        Self {
            profile: profile.clone(),
            base: base.to_owned(),
            state: State::Starting,
            shell: None,
            parser: vt100::Parser::new_with_callbacks(
                vt100::Parser::DEFAULT_ROWS,
                vt100::Parser::DEFAULT_COLS,
                HOT_ROWS,
                Replies::default(),
            ),
            viewport: Viewport::default(),
            pending_copy: None,
            fonts: Fonts::new(hwnd, 15),
            high_surrogate: None,
            selection: None,
            drag: None,
            wheel_delta: 0,
            restart_delay: RESTART_DELAY,
        }
    }

    unsafe fn resize(&mut self, hwnd: HWND) {
        let mut bounds = RECT::default();
        GetClientRect(hwnd, &mut bounds);
        if bounds.right <= 0 || bounds.bottom <= 0 {
            return;
        }
        let s = |n| scale(hwnd, n);
        let spacing = ((bounds.right - s(8)) / BUTTONS.len() as i32).clamp(1, s(32));
        let width = (spacing - s(4)).max(1);
        let mut left = bounds.right - s(7) - width - (BUTTONS.len() as i32 - 1) * spacing;
        let buttons = BUTTONS.map(|(id, _)| {
            let x = left;
            left += spacing;
            (GetDlgItem(hwnd, id.into()), x, s(5), width, s(27))
        });
        place_controls(&buttons);
        let size = self.fonts.grid(&bounds);
        if self.shell.is_none() && matches!(self.state, State::Starting) {
            self.start(hwnd);
        } else if self.parser.screen().size() != (size.rows, size.cols) {
            self.selection = None;
            self.viewport.resize(&mut self.parser, size);
            if let Some(shell) = &self.shell {
                let _ = shell.input.send(Input::Resize(size));
            }
        }
        invalidate(hwnd);
    }

    unsafe fn start(&mut self, hwnd: HWND) {
        self.shell = None;
        self.wheel_delta = 0;
        self.drag = None;
        let mut bounds = RECT::default();
        GetClientRect(hwnd, &mut bounds);
        let size = self.fonts.grid(&bounds);
        self.state = State::Starting;
        label(hwnd, "终端 · 正在连接");
        self.selection = None;
        self.viewport = Viewport::default();
        self.pending_copy = None;
        self.high_surrogate = None;
        self.parser =
            vt100::Parser::new_with_callbacks(size.rows, size.cols, HOT_ROWS, Replies::default());
        self.shell = Some(Shell::start(&self.profile, &self.base, size));
        SetTimer(hwnd, 1, 24, None);
        invalidate(hwnd);
    }

    fn status(&self) -> Option<(&str, u32)> {
        match &self.state {
            State::Starting => Some(("正在连接终端…", MUTED)),
            State::Running(_) => None,
            State::Restart(_) => Some(("终端已断开，正在重启…", MUTED)),
            State::Failed(message) => Some((message, FAILURE)),
        }
    }

    unsafe fn poll(&mut self, hwnd: HWND) {
        self.finish_copy(hwnd);
        if let State::Restart(at) = self.state
            && Instant::now() >= at
        {
            self.start(hwnd);
        }
        let Some(shell) = &self.shell else { return };
        // Drain a bounded batch while hidden too, but only paint once per batch.
        let started = Instant::now();
        for index in 0..16 {
            match shell.output.try_recv() {
                Ok(Output::Ready) => {
                    self.state = State::Running(Instant::now());
                    label(hwnd, "终端 · 已连接");
                }
                Ok(Output::Bytes(bytes)) => {
                    self.viewport.process(&mut self.parser, &bytes);
                    let replies = &mut self.parser.callbacks_mut().bytes;
                    if !replies.is_empty() {
                        let _ = shell.input.send(Input::Bytes(std::mem::take(replies)));
                    }
                    if started.elapsed() >= Duration::from_millis(6) {
                        break;
                    }
                }
                Ok(Output::Failed(message)) => {
                    self.shell = None;
                    self.state = State::Failed(format!("{message}\n按 Enter 重试。"));
                    label(hwnd, "终端 · 连接失败");
                    KillTimer(hwnd, 1);
                    break;
                }
                Err(TryRecvError::Empty) if index == 0 => return,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // Never replay pending keystrokes on the replacement PTY.
                    self.shell = None;
                    if matches!(self.state, State::Running(t) if t.elapsed() > Duration::from_secs(5))
                    {
                        self.restart_delay = RESTART_DELAY;
                    }
                    self.state = State::Restart(Instant::now() + self.restart_delay);
                    self.restart_delay = (self.restart_delay * 2).min(Duration::from_secs(8));
                    label(hwnd, "终端 · 正在重启");
                    break;
                }
            }
        }
        if IsWindowVisible(hwnd) != 0 {
            invalidate(hwnd);
        }
    }
}

pub unsafe fn register_window() -> std::io::Result<()> {
    register("SftPier.Terminal", Some(window))
}

// Translate text keys only after giving the terminal a chance to consume
// shortcuts. Dialog navigation would otherwise eat Tab, Escape and Enter.
pub unsafe fn dispatch(parent: HWND, msg: &MSG) -> bool {
    // Some Windows settings route wheel input to the focused file control
    // even when the pointer is over the terminal.
    if msg.message == WM_MOUSEWHEEL && msg.wParam & MK_CONTROL != 0 {
        let view = GetDlgItem(parent, VIEW.into());
        if !view.is_null() && msg.hwnd != view && IsWindowVisible(view) != 0 {
            let point = POINT {
                x: msg.lParam as i16 as i32,
                y: (msg.lParam >> 16) as i16 as i32,
            };
            let mut bounds = RECT::default();
            GetWindowRect(view, &mut bounds);
            if PtInRect(&bounds, point) != 0 {
                SendMessageW(view, WM_MOUSEWHEEL, msg.wParam, msg.lParam);
                return true;
            }
        }
    }
    if GetDlgCtrlID(msg.hwnd) != VIEW as i32 {
        return false;
    }
    if matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
        if DispatchMessageW(msg) == 0 {
            TranslateMessage(msg);
        }
    } else {
        TranslateMessage(msg);
        DispatchMessageW(msg);
    }
    true
}

unsafe extern "system" fn window(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_DRAWITEM && lp != 0 {
        draw_button(&*(lp as *const DRAWITEMSTRUCT));
        return 1;
    }
    let data = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RefCell<View>;
    if !data.is_null() && msg == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(Box::from_raw(data));
    } else if let Some(cell) = data.as_ref()
        && let Ok(mut view) = cell.try_borrow_mut()
    {
        match msg {
            WM_COMMAND if matches!(wp as u16, COPY_ALL | TRIM | RESET) => {
                match wp as u16 {
                    COPY_ALL => view.copy_all(),
                    TRIM => {
                        let view = &mut *view;
                        view.pending_copy = None;
                        view.viewport.trim(&mut view.parser);
                        invalidate(hwnd);
                    }
                    _ => {
                        view.restart_delay = RESTART_DELAY;
                        view.start(hwnd);
                    }
                }
                drop(view);
                SetFocus(hwnd);
                return 0;
            }
            WM_COMMAND if matches!(wp as u16, RIGHT | BOTTOM | HIDE) => {
                PostMessageW(GetParent(hwnd), WM_COMMAND, wp, lp);
                return 0;
            }
            WM_ERASEBKGND => return 1,
            WM_SIZE => {
                view.resize(hwnd);
                return 0;
            }
            WM_DPICHANGED_AFTERPARENT => {
                view.fonts = Fonts::new(hwnd, view.fonts.size);
                view.resize(hwnd);
                RedrawWindow(
                    hwnd,
                    std::ptr::null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ALLCHILDREN,
                );
                return 0;
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                view.paint(hwnd, dc);
                EndPaint(hwnd, &paint);
                return 0;
            }
            WM_PRINTCLIENT => {
                view.paint(hwnd, wp as HDC);
                return 0;
            }
            WM_TIMER => {
                view.poll(hwnd);
                return 0;
            }
            WM_GETDLGCODE => return DLGC_WANTALLKEYS as isize,
            WM_SETFOCUS => {
                CreateCaret(hwnd, null_mut(), 1, view.fonts.height);
                invalidate(hwnd);
                return 0;
            }
            WM_KILLFOCUS => {
                DestroyCaret();
                view.high_surrogate = None;
                invalidate(hwnd);
                return 0;
            }
            WM_LBUTTONDOWN => {
                drop(view);
                SetFocus(hwnd);
                SetCapture(hwnd);
                let mut view = cell.borrow_mut();
                view.mouse(hwnd, lp, true);
                invalidate(hwnd);
                return 0;
            }
            WM_MOUSEMOVE if GetCapture() == hwnd => {
                view.mouse(hwnd, lp, false);
                invalidate(hwnd);
                return 0;
            }
            WM_LBUTTONUP if GetCapture() == hwnd => {
                drop(view);
                ReleaseCapture();
                return 0;
            }
            WM_CAPTURECHANGED => {
                view.drag = None;
                invalidate(hwnd);
                return 0;
            }
            WM_RBUTTONDOWN if (lp >> 16) as i16 as i32 >= scale(hwnd, 37) => {
                drop(view);
                SetFocus(hwnd);
                let mut view = cell.borrow_mut();
                if view.selected().is_some() {
                    view.copy(hwnd);
                } else {
                    view.paste(hwnd);
                }
                return 0;
            }
            WM_MOUSEWHEEL => {
                view.wheel(hwnd, wp);
                return 0;
            }
            WM_KEYDOWN => return view.key(hwnd, wp as u16) as isize,
            WM_SYSKEYDOWN if lp & (1 << 29) != 0 && view.alt_navigation(hwnd, wp as u16) => {
                return 1;
            }
            // Let TranslateMessage apply the active layout and Shift. Windows
            // reserves Alt+Space for the window menu and sends AltGr as WM_CHAR.
            WM_CHAR | WM_SYSCHAR
                if msg == WM_CHAR || (lp & (1 << 29) != 0 && wp != VK_SPACE as usize) =>
            {
                view.character(hwnd, wp as u16, msg == WM_SYSCHAR);
                return 0;
            }
            WM_PASTE => {
                view.paste(hwnd);
                return 0;
            }
            WM_COPY => {
                view.copy(hwnd);
                return 0;
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(rows: u16, cols: u16) -> Size {
        Size {
            rows: rows.try_into().unwrap(),
            cols: cols.try_into().unwrap(),
        }
    }

    fn parser(rows: u16, cols: u16) -> vt100::Parser<Replies> {
        let s = size(rows, cols);
        vt100::Parser::new_with_callbacks(s.rows, s.cols, HOT_ROWS, Replies::default())
    }

    fn copied(terminal: &vt100::Parser<Replies>) -> String {
        let data: Vec<_> = history::Snapshot::new(terminal).unicode().collect();
        assert_eq!(data.last(), Some(&0));
        String::from_utf16(&data[..data.len() - 1]).unwrap()
    }

    #[test]
    fn full_history_evicts_oldest_and_preserves_view_during_output() {
        let mut terminal = parser(4, 32);
        let mut view = Viewport::default();
        for i in 0..100_010 {
            terminal.process(format!("\x1b[32m行 {i}\x1b[0m\r\n").as_bytes());
        }
        view.scroll(&mut terminal, 63);
        assert_eq!(terminal.screen().scrollback(), 63);
        let page = terminal.screen().contents();
        view.process(&mut terminal, b"next\r\nnext\r\nnext\r\n");
        assert_eq!(view.screen(&terminal).contents(), page);
        view.scroll(&mut terminal, 100_000);
        let top = view.screen(&terminal);
        assert_eq!(top.contents(), "行 10\n行 11\n行 12\n行 13");
        assert_eq!(top.cell(0, 0).unwrap().fgcolor(), vt100::Color::Idx(2));
        for index in [50_000, 99_935, 99_936, 99_999, 100_000, 0] {
            view.seek(&mut terminal, index);
            assert_eq!(view.range(&terminal), (index, 100_000));
            let first = if index == 100_000 {
                "next".to_owned()
            } else {
                format!("行 {}", index + 10)
            };
            assert_eq!(
                view.screen(&terminal).contents().lines().next(),
                Some(first.as_str())
            );
        }
        let all = copied(&terminal);
        assert_eq!(all.lines().count(), 100_003);
        assert!(all.starts_with("行 10\r\n行 11\r\n"));
        assert!(all.ends_with("行 100009\r\nnext\r\nnext\r\nnext"));
        assert!(!all.contains('\x1b'));
        view.resize(&mut terminal, size(8, 17));
        assert_eq!(copied(&terminal), all);
        view.scroll(&mut terminal, -100_000);
        assert_eq!(view.screen(&terminal).scrollback(), 0);
        assert!(view.screen(&terminal).contents().ends_with("next"));
        view.scroll(&mut terminal, 500);
        let first = view
            .screen(&terminal)
            .contents()
            .lines()
            .next()
            .unwrap()
            .to_owned();
        view.resize(&mut terminal, size(8, 6));
        assert!(view.screen(&terminal).contents().starts_with(&first));
    }

    #[test]
    fn ctrl_l_scrolls_output_before_the_shell_redraws_the_input() {
        for clear in ["\x1b[H\x1b[2J", "\x1b[1;1H\x1b[J", "\x1b[2J\x1b[H"] {
            let mut terminal = parser(5, 10);
            let mut view = Viewport::default();
            let history = "previous\r\n".repeat(100);
            view.process(&mut terminal, history.as_bytes());
            view.process(
                &mut terminal,
                "\x1b[32m中文123456789\x1b[0m\r\n$ abcdefghijk".as_bytes(),
            );
            let before = copied(&terminal);
            view.request_clear(terminal.screen());
            for byte in clear.bytes() {
                // Typing before a split SSH reply finishes also jumps to bottom.
                view.bottom(&mut terminal);
                view.process(&mut terminal, &[byte]);
            }
            view.process(&mut terminal, b"$ abcdefghijk");
            assert_eq!(terminal.screen().contents(), "$ abcdefghijk");
            assert_eq!(copied(&terminal), before);
            view.scroll(&mut terminal, 2);
            let screen = view.screen(&terminal);
            assert_eq!(screen.contents(), "中文123456789\n$ abcdefghijk");
            assert_eq!(screen.cell(0, 0).unwrap().fgcolor(), vt100::Color::Idx(2));
            view.bottom(&mut terminal);
            view.resize(&mut terminal, size(7, 16));
            assert_eq!(copied(&terminal), before);
        }
    }

    #[test]
    fn ctrl_l_waits_for_a_real_clear_on_the_primary_screen() {
        let mut terminal = parser(4, 12);
        let mut view = Viewport::default();
        view.process(&mut terminal, b"one\r\ntwo\r\nthree\r\n$ ");
        view.request_clear(terminal.screen());
        view.process(&mut terminal, b"\x1b[H\x1b[2J$ ");
        assert_eq!(copied(&terminal), "one\r\ntwo\r\nthree\r\n$ ");
        view.request_clear(terminal.screen());
        view.process(&mut terminal, b"\x1b[H\x1b[2J$ ");
        assert_eq!(copied(&terminal), "one\r\ntwo\r\nthree\r\n$ ");
        view.process(&mut terminal, b"\r\n$ ");
        view.request_clear(terminal.screen());
        view.process(&mut terminal, b"echo J\x1b[J");
        assert_eq!(terminal.screen().contents(), "$ \n$ echo J");
        view.process(&mut terminal, b"\x1b[?1049hfirst\r\nsecond");
        view.request_clear(terminal.screen());
        view.process(&mut terminal, b"\x1b[H\x1b[2Japp\x1b[?1049l");
        assert_eq!(copied(&terminal), "one\r\ntwo\r\nthree\r\n$ \r\n$ echo J");
    }

    #[test]
    fn trim_keeps_the_view_and_later_output_across_both_history_buffers() {
        for scroll in [0, 1, 17, 63, 64, 65, 150] {
            let mut terminal = parser(4, 12);
            let mut view = Viewport::default();
            let lines = (0..200).map(|n| format!("line {n}")).collect::<Vec<_>>();
            view.process(&mut terminal, lines.join("\r\n").as_bytes());
            view.scroll(&mut terminal, scroll);
            let page = view.screen(&terminal).contents();
            let kept = lines[196 - scroll as usize..].join("\r\n");
            view.process(&mut terminal, b"\x1b[?2004h\x1b[3");
            view.trim(&mut terminal);
            view.scroll(&mut terminal, 500);
            assert_eq!(view.screen(&terminal).contents(), page);
            assert_eq!(copied(&terminal), kept);
            view.process(&mut terminal, b"2m!");
            assert!(terminal.screen().bracketed_paste());
            assert_eq!(terminal.screen().cursor_position(), (3, 9));
            view.resize(&mut terminal, size(6, 9));
            assert_eq!(copied(&terminal), format!("{kept}!"));
            view.bottom(&mut terminal);
            view.trim(&mut terminal);
            assert_eq!(
                copied(&terminal),
                terminal.screen().contents().replace('\n', "\r\n")
            );
        }
    }

    #[test]
    fn trim_does_not_rearchive_discarded_native_rows() {
        let mut terminal = parser(3, 12);
        let mut view = Viewport::default();
        view.process(&mut terminal, b"old\r\n".repeat(90).as_slice());
        view.process(&mut terminal, b"first\r\nsecond\r\nthird\r\nfourth");
        view.scroll(&mut terminal, 1);
        view.trim(&mut terminal);
        view.process(&mut terminal, &b"\r\nnext".repeat(70));
        assert_eq!(view.screen(&terminal).contents(), "first\nsecond\nthird");
        assert_eq!(
            copied(&terminal),
            format!(
                "first\r\nsecond\r\nthird\r\nfourth{}",
                "\r\nnext".repeat(70)
            )
        );
    }

    #[test]
    fn growing_a_full_screen_app_cannot_restore_trimmed_history() {
        let mut terminal = parser(3, 12);
        let mut view = Viewport::default();
        view.process(&mut terminal, b"old\r\nold\r\nkeep\r\n1\r\n2\r\n3");
        view.scroll(&mut terminal, 1);
        view.trim(&mut terminal);
        view.process(&mut terminal, b"\x1b[?1049happ\x1b[3");
        view.resize(&mut terminal, size(8, 12));
        view.process(&mut terminal, b"2m!");
        assert_eq!(copied(&terminal), "app!");
        view.process(&mut terminal, b"\x1b[?1049l");
        assert_eq!(copied(&terminal), "keep\r\n1\r\n2\r\n3");
    }

    #[test]
    fn trim_inside_rewrapped_history_keeps_colour_and_soft_breaks() {
        let mut terminal = parser(4, 16);
        let mut view = Viewport::default();
        let line = "中文 abcdefghijklmnopqrstuvwxyz";
        view.process(
            &mut terminal,
            format!("\x1b[31m{line}\x1b[0m\r\n").repeat(300).as_bytes(),
        );
        view.resize(&mut terminal, size(4, 9));
        view.scroll(&mut terminal, 2000);
        view.scroll(&mut terminal, -6);
        let page = view.screen(&terminal).contents();
        view.trim(&mut terminal);
        view.scroll(&mut terminal, 100);
        assert_eq!(view.screen(&terminal).contents(), page);
        assert_eq!(
            view.screen(&terminal).cell(0, 0).unwrap().fgcolor(),
            vt100::Color::Idx(1)
        );
        let expected = format!("nopqrstuvwxyz{}", format!("\r\n{line}").repeat(298));
        assert_eq!(copied(&terminal), expected);
        view.resize(&mut terminal, size(4, 32));
        assert_eq!(copied(&terminal), expected);
    }

    #[test]
    fn archived_wraps_survive_zoom_copy_and_clear() {
        let mut terminal = parser(4, 16);
        let mut view = Viewport::default();
        let line = "中文 abcdefghijklmnopqrstuvwxyz";
        let text = format!("\x1b[31m{line}\x1b[0m\r\n\r\n").repeat(300);
        view.process(&mut terminal, text.as_bytes());
        view.process(&mut terminal, b"$ ");
        let snapshot = history::Snapshot::new(&terminal);
        for width in [9, 35, 16] {
            view.resize(&mut terminal, size(4, width));
            assert_eq!(
                copied(&terminal),
                format!("{}$ ", format!("{line}\r\n\r\n").repeat(300))
            );
        }
        view.scroll(&mut terminal, 2000);
        let top = view.screen(&terminal).contents();
        assert!(top.starts_with(line));
        view.scroll(&mut terminal, -1);
        assert!(
            view.screen(&terminal)
                .contents()
                .starts_with("lmnopqrstuvwxyz")
        );
        view.scroll(&mut terminal, 1);
        assert_eq!(view.screen(&terminal).contents(), top);
        view.process(&mut terminal, b"\x1b[2J\x1b[H\x1b[3");
        view.process(&mut terminal, b"Jnew");
        assert_eq!(copied(&terminal), "new");
        assert!(snapshot.unicode().count() > 8000);
    }

    #[test]
    fn zoom_and_redock_keep_colored_history_and_input_modes() {
        let mut terminal = parser(6, 32);
        terminal.process("\x1b[?2004h\x1b[?1h\x1b[1;34m项目  README.txt\x1b[0m\r\n$ echo 123456789\r\n123456789\r\n$ ".as_bytes());
        let original = terminal.screen().contents();
        resize_screen(&mut terminal, size(3, 9));
        assert!(terminal.screen().scrollback_len() > 0);
        assert_eq!(terminal.screen().cursor_position(), (2, 2));
        resize_screen(&mut terminal, size(6, 32));
        let screen = terminal.screen();
        assert_eq!(screen.contents(), original);
        assert_eq!(screen.cursor_position(), (3, 2));
        assert!(screen.application_cursor() && screen.bracketed_paste());
        assert_eq!(screen.cell(0, 7).unwrap().fgcolor(), vt100::Color::Idx(4));
        assert!(screen.cell(0, 0).unwrap().bold());
        assert!(screen.cell(0, 0).unwrap().is_wide());
    }

    #[test]
    fn resizing_preserves_an_edited_line_and_split_server_sequences() {
        let mut terminal = parser(4, 20);
        terminal.process(b"$ abcdefghij\x1b[5D\x1b[3");
        resize_screen(&mut terminal, size(4, 8));
        terminal.process(b"1mX\x1b[6");
        terminal.process(b"n");
        assert_eq!(terminal.screen().contents(), "$ abcdeXghij");
        assert_eq!(
            terminal.screen().cell(0, 7).unwrap().fgcolor(),
            vt100::Color::Idx(1)
        );
        assert_eq!(terminal.callbacks().bytes, b"\x1b[1;8R");
        terminal.process(b"\x1b[2;5H\r\n\xe6");
        resize_screen(&mut terminal, size(4, 20));
        terminal.process(b"\x96\x87");
        assert_eq!(terminal.screen().contents(), "$ abcdeXghij\n文");
    }
}
