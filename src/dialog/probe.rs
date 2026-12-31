//! A test is advisory. Dropping its receiver invalidates late results when
//! fields change, a different test starts or the form closes.
use super::layout::Panel;
use crate::{config::Profile, remote, win::*};
use std::{
    io,
    path::Path,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{Input::KeyboardAndMouse::EnableWindow, WindowsAndMessaging::*},
};

pub(super) const TEST: usize = 7;
pub(super) const DETAILS: usize = 9;
const STATUS: i32 = 8;

#[derive(Default)]
pub(super) enum Probe {
    #[default]
    Idle,
    Pending(Receiver<Result<(), String>>),
    Succeeded,
    Failed(String),
}

impl Probe {
    pub(super) unsafe fn create(panel: &Panel, y: i32) {
        panel.control(
            STATUS as usize,
            "STATIC",
            "",
            WS_VISIBLE | 0x0200,
            [panel.layout.input_x(), y, 238, 30],
        );
        panel.control(
            DETAILS,
            "BUTTON",
            "详情",
            WS_TABSTOP,
            [406 + panel.layout.margin, y, 64, 30],
        );
    }

    pub(super) unsafe fn start(
        &mut self,
        hwnd: HWND,
        profile: Profile,
        base: &Path,
    ) -> io::Result<()> {
        if matches!(self, Self::Pending(_)) {
            return Ok(());
        }
        let base = base.to_owned();
        let (tx, rx) = mpsc::channel();
        thread::Builder::new().spawn(move || {
            let _ = tx.send(remote::probe(&profile, &base).map_err(|e| e.to_string()));
        })?;
        *self = Self::Pending(rx);
        self.render(hwnd, "");
        SetTimer(hwnd, TEST, 100, None);
        Ok(())
    }

    pub(super) unsafe fn reset(&mut self, hwnd: HWND, hint: &str) {
        KillTimer(hwnd, TEST);
        *self = Self::Idle;
        self.render(hwnd, hint);
    }

    pub(super) unsafe fn poll(&mut self, hwnd: HWND) {
        if !self.receive() {
            return;
        }
        KillTimer(hwnd, TEST);
        self.render(hwnd, "");
    }

    fn receive(&mut self) -> bool {
        let Self::Pending(rx) = self else {
            return false;
        };
        *self = match rx.try_recv() {
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Self::Failed("测试已中断。".into()),
            Ok(Ok(())) => Self::Succeeded,
            Ok(Err(message)) => Self::Failed(message),
        };
        true
    }

    pub(super) unsafe fn render(&self, hwnd: HWND, hint: &str) {
        let (message, color) = match self {
            Self::Idle => (hint, MUTED),
            Self::Pending(_) => ("正在测试连接…", MUTED),
            Self::Succeeded => ("测试成功，远程目录可用。", STATUS_TEXT_SUCCESS),
            Self::Failed(_) => ("测试失败，仍可保存此连接。", FAILURE),
        };
        let status = GetDlgItem(hwnd, STATUS);
        SetWindowLongPtrW(status, GWLP_USERDATA, color as isize);
        label(status, message);
        EnableWindow(
            GetDlgItem(hwnd, TEST as i32),
            i32::from(!matches!(self, Self::Pending(_))),
        );
        ShowWindow(
            GetDlgItem(hwnd, DETAILS as i32),
            if matches!(self, Self::Failed(_)) {
                SW_SHOW
            } else {
                SW_HIDE
            },
        );
    }
}

#[test]
fn stale_results_and_disconnected_probes_cannot_report_success() {
    let (old, rx) = mpsc::channel();
    let mut state = Probe::Pending(rx);
    assert!(!state.receive());
    let (new, rx) = mpsc::channel();
    state = Probe::Pending(rx);
    assert!(old.send(Ok(())).is_err());
    drop(new);
    assert!(state.receive());
    assert!(matches!(state, Probe::Failed(_)));
    assert!(!state.receive());
}
