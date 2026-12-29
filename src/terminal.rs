//! A native child window owns one remote PTY, including while hidden.
#![allow(unsafe_op_in_unsafe_fn)]

mod dock;
mod input;
mod paint;
mod shell;

pub(crate) use dock::Dock;
pub(crate) use paint::draw_button;

use crate::{config::Profile, win::*};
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

type Position = (u16, u16);
const HISTORY: usize = 500;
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
struct Replies(Vec<u8>);

impl vt100::Callbacks for Replies {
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
                    self.0,
                    "\x1b[{};{}R",
                    row + 1,
                    (col + 1).min(screen.size().1.get())
                );
            }
            ('n', [[5]]) => self.0.extend_from_slice(b"\x1b[0n"),
            ('c', [] | [[0]]) => self.0.extend_from_slice(b"\x1b[?1;2c"),
            _ => {}
        }
    }
}

// vt100 normally truncates each row when a pane gets narrower. Rewrap shell
// output from logical lines (including scrollback) instead. Programs drawing
// a fixed grid or using the alternate screen redraw on SSH window-change.
fn resize_screen(screen: &mut vt100::Screen, size: Size) {
    use vt100::capture::BasicFormattedCaptureRange;

    let (rows, cols) = screen.size();
    if size.cols == cols || screen.alternate_screen() {
        screen.set_size(size.rows, size.cols);
        return;
    }

    let scrollback = screen.scrollback();
    screen.set_scrollback(0);
    let (row, col) = screen.cursor_position();
    let mut contents = String::new();
    screen
        .write_contents_formatted_basic(
            &mut contents,
            BasicFormattedCaptureRange::Full(&mut Default::default()),
        )
        .unwrap();
    let blank_lines = "\n".repeat(usize::from(rows.get() - row - 1));
    let Some(lines) = contents.strip_suffix(&blank_lines) else {
        screen.set_size(size.rows, size.cols);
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
    std::mem::swap(screen, redraw.screen_mut());
    redraw.set_size(size.rows, size.cols);
    redraw.process(b"\x1b[0m\x1b[H\x1b[2J\x1b[3J");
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
    screen.set_scrollback(scrollback);
}

struct View {
    profile: Profile,
    base: PathBuf,
    state: State,
    shell: Option<Shell>,
    parser: vt100::Parser<Replies>,
    fonts: Fonts,
    high_surrogate: Option<u16>,
    selection: Option<(Position, Position)>,
    wheel_delta: i32,
    restart_delay: Duration,
}

impl View {
    unsafe fn new(hwnd: HWND, profile: &Profile, base: &Path) -> Self {
        for (id, caption) in [
            (RIGHT, "停靠在右侧"),
            (BOTTOM, "停靠在下方"),
            (HIDE, "隐藏终端"),
        ] {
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
                HISTORY,
                Replies::default(),
            ),
            fonts: Fonts::new(hwnd, 15),
            high_surrogate: None,
            selection: None,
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
        for (id, x) in [(RIGHT, 99), (BOTTOM, 67), (HIDE, 35)] {
            SetWindowPos(
                GetDlgItem(hwnd, id.into()),
                null_mut(),
                bounds.right - s(x),
                s(5),
                s(28),
                s(27),
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
        let size = self.fonts.grid(&bounds);
        if self.shell.is_none() && matches!(self.state, State::Starting) {
            self.start(hwnd);
        } else if self.parser.screen().size() != (size.rows, size.cols) {
            self.selection = None;
            resize_screen(self.parser.screen_mut(), size);
            if let Some(shell) = &self.shell {
                let _ = shell.input.send(Input::Resize(size));
            }
        }
        invalidate(hwnd);
    }

    unsafe fn start(&mut self, hwnd: HWND) {
        let mut bounds = RECT::default();
        GetClientRect(hwnd, &mut bounds);
        let size = self.fonts.grid(&bounds);
        self.state = State::Starting;
        label(hwnd, "终端 · 正在连接");
        self.selection = None;
        self.high_surrogate = None;
        self.parser =
            vt100::Parser::new_with_callbacks(size.rows, size.cols, HISTORY, Replies::default());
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
        if let State::Restart(at) = self.state
            && Instant::now() >= at
        {
            self.start(hwnd);
        }
        let Some(shell) = &self.shell else { return };
        // Drain a bounded batch while hidden too, but only paint once per batch.
        for index in 0..16 {
            match shell.output.try_recv() {
                Ok(Output::Ready) => {
                    self.state = State::Running(Instant::now());
                    label(hwnd, "终端 · 已连接");
                }
                Ok(Output::Bytes(bytes)) => {
                    self.parser.process(&bytes);
                    let replies = &mut self.parser.callbacks_mut().0;
                    if !replies.is_empty() {
                        let _ = shell.input.send(Input::Bytes(std::mem::take(replies)));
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
    if msg.message == WM_KEYDOWN {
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
                let pos = view.position(lp);
                view.selection = Some((pos, pos));
                invalidate(hwnd);
                return 0;
            }
            WM_MOUSEMOVE if GetCapture() == hwnd => {
                let pos = view.position(lp);
                if let Some((_, end)) = &mut view.selection {
                    *end = pos;
                }
                invalidate(hwnd);
                return 0;
            }
            WM_LBUTTONUP if GetCapture() == hwnd => {
                ReleaseCapture();
                return 0;
            }
            WM_MOUSEWHEEL => {
                view.wheel(hwnd, wp);
                return 0;
            }
            WM_KEYDOWN => return view.key(hwnd, wp as u16) as isize,
            WM_CHAR => {
                view.character(hwnd, wp as u16);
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
        vt100::Parser::new_with_callbacks(s.rows, s.cols, HISTORY, Replies::default())
    }

    #[test]
    fn zoom_and_redock_keep_colored_history_and_input_modes() {
        let mut terminal = parser(6, 32);
        terminal.process("\x1b[?2004h\x1b[?1h\x1b[1;34m项目  README.txt\x1b[0m\r\n$ echo 123456789\r\n123456789\r\n$ ".as_bytes());
        let original = terminal.screen().contents();
        resize_screen(terminal.screen_mut(), size(3, 9));
        assert!(terminal.screen().scrollback_len() > 0);
        assert_eq!(terminal.screen().cursor_position(), (2, 2));
        resize_screen(terminal.screen_mut(), size(6, 32));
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
        resize_screen(terminal.screen_mut(), size(4, 8));
        terminal.process(b"1mX\x1b[6");
        terminal.process(b"n");
        assert_eq!(terminal.screen().contents(), "$ abcdeXghij");
        assert_eq!(
            terminal.screen().cell(0, 7).unwrap().fgcolor(),
            vt100::Color::Idx(1)
        );
        assert_eq!(terminal.callbacks().0, b"\x1b[1;8R");
        terminal.process(b"\x1b[2;5H\r\n\xe6");
        resize_screen(terminal.screen_mut(), size(4, 20));
        terminal.process(b"\x96\x87");
        assert_eq!(terminal.screen().contents(), "$ abcdeXghij\n文");
    }
}
