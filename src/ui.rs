//! Composition root for one native window. Win32 dispatch, session events,
//! commands and drawing have separate entry points and share one UI thread.
#![allow(unsafe_op_in_unsafe_fn)]

mod actions;
mod controls;
mod copy_paths;
mod directory;
mod drag;
mod edit;
mod events;
mod ids;
mod menu;
mod metrics;
mod paint;
mod profiles;
mod rows;
mod sort;
mod transfer_status;
mod transfers;
#[cfg(feature = "verify-ui")]
mod verify;
mod window;

use crate::{
    config::Profiles, monitor::Monitor, remote::Directory, terminal, transfer::Stop, worker::Worker,
};
use controls::Controls;
use drag::Drag;
use edit::EditStatus;
use rows::Rows;
use std::time::Instant;
use transfers::TransferView;
use windows_sys::Win32::Foundation::HWND;

pub(crate) use window::run;

struct Startup {
    profiles: Profiles,
    #[cfg(feature = "verify-ui")]
    scenario: Option<verify::Scenario>,
}

#[cfg(not(feature = "verify-ui"))]
impl Startup {
    fn open() -> std::io::Result<Self> {
        Ok(Self {
            profiles: Profiles::open()?,
        })
    }
}

/// A foreground request has exactly one completion. Background editing and
/// the monitor continue independently while this slot is occupied.
#[derive(Default)]
enum Activity {
    #[default]
    Idle,
    Request,
    Transfer(Stop),
}

impl Activity {
    fn busy(&self) -> bool {
        !matches!(self, Self::Idle)
    }

    fn stop(&self) -> Option<&Stop> {
        match self {
            Self::Transfer(stop) => Some(stop),
            _ => None,
        }
    }
}

struct App {
    #[cfg(feature = "verify-ui")]
    scenario: Option<verify::Scenario>,
    controls: Controls,
    rows: Rows,
    sort: sort::Sort,
    profiles: Profiles,
    terminal: terminal::Dock,
    groups: profiles::Groups,
    reorder: Option<profiles::Reorder>,
    session: Option<Worker>,
    directory: Option<Directory>,
    monitor: Option<Monitor>,
    activity: Activity,
    transfer: TransferView,
    drag: Drag,
    edit: Option<EditStatus>,
    filtering: bool,
    entered: Instant,
}

impl App {
    unsafe fn new(hwnd: HWND, startup: Startup) -> Self {
        let controls = Controls::new(hwnd);
        let terminal = terminal::Dock::new(hwnd, controls.list);
        let mut app = Self {
            controls,
            rows: Rows::default(),
            sort: sort::Sort::default(),
            profiles: startup.profiles,
            groups: profiles::Groups::default(),
            reorder: None,
            #[cfg(feature = "verify-ui")]
            scenario: startup.scenario,
            terminal,
            session: None,
            directory: None,
            monitor: None,
            activity: Activity::Idle,
            transfer: TransferView::default(),
            drag: Drag::default(),
            edit: None,
            filtering: false,
            entered: Instant::now(),
        };
        app.controls.fonts(hwnd);
        app.populate();
        #[cfg(feature = "verify-ui")]
        if let Some(scenario) = &app.scenario {
            app.start_connection(scenario.profile.clone());
        }
        app
    }

    fn can_leave(&self) -> bool {
        !self.activity.busy() && self.edit.is_none()
    }
}
