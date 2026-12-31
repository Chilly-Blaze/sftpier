//! Transfer presentation is separate from the active worker request. A
//! completed bar can fade after the worker has already accepted new work.
use super::{App, ids::*, transfer_status};
use crate::{
    drop_target,
    remote::Directory,
    transfer::{Progress, Stop, Transfer},
    win::*,
    worker::Request,
};
use std::time::{Duration, Instant};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};

const COMPLETION_TIME: Duration = Duration::from_millis(1600);
pub(super) const FULL: u32 = 10_000;

#[derive(Default)]
pub(super) struct TransferView {
    progress: Option<Progress>,
    pub detail: Option<String>,
    shown: u32,
    completed: Option<Instant>,
}

impl TransferView {
    fn target(&self) -> Option<u32> {
        let p = self.progress.as_ref()?;
        if self.completed.is_some() {
            return Some(FULL);
        }
        if p.total > 0 {
            return Some(
                (f64::from(FULL) * p.bytes as f64 / p.total as f64).min(f64::from(FULL)) as u32,
            );
        }
        Some(
            p.done
                .min(p.count)
                .saturating_mul(FULL as usize)
                .checked_div(p.count)
                .unwrap_or(0) as u32,
        )
    }
}

impl App {
    pub(super) unsafe fn clear_progress(&mut self) {
        self.transfer.completed = None;
        if self.transfer.progress.take().is_some() {
            ShowWindow(self.controls.progress_bar, SW_HIDE);
        }
    }

    pub(super) unsafe fn launch_transfer(&mut self, hwnd: HWND, transfer: Transfer) {
        let Some(dir) = &self.directory else { return };
        if !self.request(Request::Transfer {
            current: dir.path.clone(),
            transfer,
            stop: Stop::default(),
        }) {
            return;
        }
        self.transfer = TransferView {
            progress: Some(Progress::default()),
            ..Default::default()
        };
        SetWindowLongPtrW(self.controls.progress_bar, GWLP_USERDATA, 0);
        ShowWindow(self.controls.progress_bar, SW_SHOW);
        self.layout(hwnd);
        self.update_progress();
    }

    pub(super) unsafe fn progress(&mut self, progress: Progress) {
        if let Some(detail) = &progress.detail {
            self.transfer.detail = Some(detail.clone());
        }
        self.transfer.progress = Some(progress);
        self.update_progress();
    }

    pub(super) unsafe fn update_progress(&self) {
        if let Some(progress) = &self.transfer.progress {
            let cancelled = self.activity.stop().is_some_and(Stop::cancelled);
            self.status(&transfer_status::message(progress, cancelled), MUTED);
        }
    }

    pub(super) unsafe fn transferred(&mut self, count: usize, directory: Option<Directory>) {
        if let Some(dir) = directory.filter(|_| !self.drag.outgoing()) {
            self.directory = Some(dir);
            self.render_directory();
        }
        if let Some(progress) = &mut self.transfer.progress {
            progress.complete();
        }
        self.transfer.completed = Some(Instant::now());
        if self.drag.outgoing() {
            self.drag.ready();
            self.status("文件已就绪，交由 Windows 复制…", MUTED);
        } else {
            let progress = self.transfer.progress.as_ref();
            let route = transfer_status::route(progress.and_then(|p| p.route));
            let message = if progress.is_some_and(|p| p.detail.is_some()) {
                format!("传输完成 · SFTP 回退 · {count} 项")
            } else {
                format!("传输完成 · {route}{count} 个项目")
            };
            self.controls.completed(&message);
        }
    }

    pub(super) unsafe fn tick_progress(&mut self) {
        if self
            .transfer
            .completed
            .is_some_and(|t| t.elapsed() >= COMPLETION_TIME)
        {
            self.clear_progress();
            if !self.activity.busy() && self.controls.showing_completion() {
                self.directory_status();
            }
            return;
        }
        let Some(target) = self.transfer.target() else {
            return;
        };
        let shown = &mut self.transfer.shown;
        if target != *shown {
            *shown = if animations() && target > *shown {
                *shown + (target - *shown).div_ceil(2)
            } else {
                target
            };
            SetWindowLongPtrW(self.controls.progress_bar, GWLP_USERDATA, *shown as isize);
            invalidate(self.controls.progress_bar);
        }
    }

    pub(super) unsafe fn transfer_command(&mut self, hwnd: HWND, id: u16) {
        if matches!(id, CANCEL_TRANSFER | FORCE_TRANSFER) {
            if let Some(stop) = self.activity.stop() {
                if id == FORCE_TRANSFER {
                    stop.force();
                } else {
                    stop.cancel();
                }
            }
            self.update_progress();
            return;
        }
        if self.activity.busy() {
            return;
        }
        let Some(dir) = &self.directory else {
            return;
        };
        let operation = if id == DOWNLOAD {
            let entries = self.selected_entries();
            if entries.is_empty() {
                return;
            }
            drop_target::select_folder(hwnd).map(|target| Transfer::Download {
                entries,
                target,
                source: dir.path.clone(),
            })
        } else {
            choose_file(hwnd, "选择要上传的文件").map(|path| Transfer::Upload {
                paths: vec![path],
                target: dir.path.clone(),
            })
        };
        if let Some(transfer) = operation {
            self.launch_transfer(hwnd, transfer);
        }
    }
}

#[test]
fn progress_uses_items_when_byte_count_is_unknown_and_completes_empty_files() {
    let mut view = TransferView::default();
    assert_eq!(view.target(), None);
    view.progress = Some(Progress {
        done: 2,
        count: 4,
        ..Default::default()
    });
    assert_eq!(view.target(), Some(FULL / 2));
    view.progress = Some(Progress {
        bytes: 120,
        total: 100,
        ..Default::default()
    });
    assert_eq!(view.target(), Some(FULL));
    view.progress = Some(Progress::default());
    assert_eq!(view.target(), Some(0));
    view.completed = Some(Instant::now());
    assert_eq!(view.target(), Some(FULL));
}
