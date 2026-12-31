//! One native child window owns the terminal, even while hidden.
//! The SSH worker speaks only bytes and grid dimensions. The viewport,
//! toolbar and input handlers belong to the UI thread.
#![allow(unsafe_op_in_unsafe_fn)]

mod clipboard;
mod dock;
mod history;
mod input;
mod paint;
mod session;
mod shell;
mod toolbar;
mod window;

pub(crate) use dock::Dock;
pub(crate) use paint::draw_button;
pub(crate) use toolbar::{BOTTOM, HIDE, OPEN, RIGHT};
pub(crate) use window::{dispatch, register_window};

use crate::config::Profile;
use history::{Replies, Search, Viewport};
use paint::Fonts;
use session::State;
use shell::Input;
use std::{
    num::NonZeroU16,
    path::{Path, PathBuf},
};
use windows_sys::Win32::Foundation::{HWND, WPARAM};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Size {
    pub cols: NonZeroU16,
    pub rows: NonZeroU16,
}

type Position = (u16, u16);
const MK_CONTROL: WPARAM = 0x0008;

struct View {
    profile: Profile,
    base: PathBuf,
    state: State,
    parser: vt100::Parser<Replies>,
    viewport: Viewport,
    search: Option<Search>,
    pending_copy: Option<clipboard::PendingCopy>,
    fonts: Fonts,
    high_surrogate: Option<u16>,
    selection: Option<(Position, Position)>,
    drag: Option<i32>,
    wheel_delta: i32,
    retry: session::Backoff,
}

impl View {
    unsafe fn new(hwnd: HWND, profile: &Profile, base: &Path) -> Self {
        toolbar::create(hwnd);
        Self {
            profile: profile.clone(),
            base: base.to_owned(),
            state: State::Idle,
            parser: history::live(Size {
                rows: vt100::Parser::DEFAULT_ROWS,
                cols: vt100::Parser::DEFAULT_COLS,
            }),
            viewport: Viewport::default(),
            search: None,
            pending_copy: None,
            fonts: Fonts::new(hwnd, 15),
            high_surrogate: None,
            selection: None,
            drag: None,
            wheel_delta: 0,
            retry: Default::default(),
        }
    }
}
