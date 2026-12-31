//! The active state owns its PTY. A replacement never inherits keystrokes,
//! display data, or pending clipboard output from its predecessor.
use super::{
    Input, Search, View, Viewport, history,
    shell::{Output, Shell},
    toolbar::QUERY,
};
use crate::win::{FAILURE, MUTED, invalidate, label};
use std::{
    sync::mpsc::TryRecvError,
    time::{Duration, Instant},
};
use windows_sys::Win32::{Foundation::*, UI::WindowsAndMessaging::*};

const TIMER: usize = 1;
const POLL_MS: u32 = 24;
const BATCH: usize = 16;
const PAINT_BUDGET: Duration = Duration::from_millis(6);

pub(super) enum State {
    Idle,
    Active {
        shell: Shell,
        ready_since: Option<Instant>,
    },
    Restart(Instant),
    Failed(String),
}

impl State {
    pub(super) fn running(&self) -> Option<&Shell> {
        match self {
            Self::Active {
                shell,
                ready_since: Some(_),
            } => Some(shell),
            _ => None,
        }
    }
}

pub(super) struct Backoff(Duration);

impl Default for Backoff {
    fn default() -> Self {
        Self(Duration::from_millis(500))
    }
}

impl Backoff {
    fn next(&mut self, uptime: Duration) -> Duration {
        if uptime > Duration::from_secs(5) {
            *self = Self::default();
        }
        let delay = self.0;
        self.0 = (delay * 2).min(Duration::from_secs(8));
        delay
    }
}

impl View {
    pub(super) unsafe fn resize(&mut self, hwnd: HWND) {
        let mut bounds = RECT::default();
        GetClientRect(hwnd, &mut bounds);
        if bounds.right <= 0 || bounds.bottom <= 0 {
            return;
        }
        self.place_tools(hwnd, bounds);
        let size = self.fonts.grid(&bounds);
        if matches!(self.state, State::Idle) {
            self.start(hwnd);
        } else if self.parser.screen().size() != (size.rows, size.cols) {
            self.selection = None;
            self.viewport.resize(&mut self.parser, size);
            if let Some(search) = &mut self.search {
                search.restart(&self.parser, search.index);
            }
            if let State::Active { shell, .. } = &self.state {
                let _ = shell.input.send(Input::Resize(size));
            }
        }
        invalidate(hwnd);
    }

    pub(super) unsafe fn start(&mut self, hwnd: HWND) {
        self.state = State::Idle;
        self.wheel_delta = 0;
        self.drag = None;
        let mut bounds = RECT::default();
        GetClientRect(hwnd, &mut bounds);
        let size = self.fonts.grid(&bounds);
        label(hwnd, "终端 · 正在连接");
        self.selection = None;
        self.viewport = Viewport::default();
        self.pending_copy = None;
        self.high_surrogate = None;
        self.parser = history::live(size);
        self.search = self.search.take().map(|_| Search::default());
        label(GetDlgItem(hwnd, QUERY.into()), "");
        self.state = State::Active {
            shell: Shell::start(&self.profile, &self.base, size),
            ready_since: None,
        };
        SetTimer(hwnd, TIMER, POLL_MS, None);
        invalidate(hwnd);
    }

    pub(super) fn status(&self) -> Option<(&str, u32)> {
        match &self.state {
            State::Idle
            | State::Active {
                ready_since: None, ..
            } => Some(("正在连接终端…", MUTED)),
            State::Active {
                ready_since: Some(_),
                ..
            } => None,
            State::Restart(_) => Some(("终端已断开，正在重启…", MUTED)),
            State::Failed(message) => Some((message, FAILURE)),
        }
    }

    fn process(&mut self, bytes: &[u8]) {
        let alternate = self.parser.screen().alternate_screen();
        self.viewport.process(&mut self.parser, bytes);
        if let Some(search) = &mut self.search {
            if alternate != self.parser.screen().alternate_screen() {
                search.restart(&self.parser, usize::MAX);
            } else {
                search.output(self.parser.screen());
            }
        }
        let replies = &mut self.parser.callbacks_mut().bytes;
        if !replies.is_empty()
            && let Some(shell) = self.state.running()
        {
            let _ = shell.input.send(Input::Bytes(std::mem::take(replies)));
        }
    }

    pub(super) unsafe fn poll(&mut self, hwnd: HWND) {
        self.finish_copy(hwnd);
        if let Some(search) = &mut self.search
            && search.step(&mut self.viewport, &mut self.parser)
        {
            invalidate(hwnd);
        }
        if let State::Restart(at) = self.state
            && Instant::now() >= at
        {
            self.start(hwnd);
        }
        // Limit both events and elapsed time so continuous output cannot
        // starve keyboard and paint messages. Drain hidden terminals too.
        let started = Instant::now();
        for index in 0..BATCH {
            let State::Active { shell, ready_since } = &mut self.state else {
                return;
            };
            match shell.output.try_recv() {
                Ok(Output::Ready) => {
                    *ready_since = Some(Instant::now());
                    label(hwnd, "终端 · 已连接");
                }
                Ok(Output::Bytes(bytes)) => {
                    self.process(&bytes);
                    if started.elapsed() >= PAINT_BUDGET {
                        break;
                    }
                }
                Ok(Output::Failed(message)) => {
                    self.state = State::Failed(format!("{message}\n按 Enter 重试。"));
                    label(hwnd, "终端 · 连接失败");
                    KillTimer(hwnd, TIMER);
                    break;
                }
                Err(TryRecvError::Empty) if index == 0 => return,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    let uptime = ready_since.map(|t| t.elapsed()).unwrap_or_default();
                    self.state = State::Restart(Instant::now() + self.retry.next(uptime));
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

#[test]
fn restart_delay_is_bounded_and_resets_after_a_stable_session() {
    let mut retry = Backoff::default();
    for millis in [500, 1000, 2000, 4000, 8000, 8000] {
        assert_eq!(retry.next(Duration::ZERO), Duration::from_millis(millis));
    }
    assert_eq!(
        retry.next(Duration::from_secs(6)),
        Duration::from_millis(500)
    );
}
