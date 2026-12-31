//! The OLE loop can re-enter this window. Never hold a mutable App borrow
//! across DoDragDrop, message dispatch, or a synchronous repaint.
use super::{App, rows::hit_row};
use crate::{
    drop_target::{self, Staged},
    remote,
    transfer::Transfer,
    win::*,
};
use std::{cell::RefCell, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Target {
    #[default]
    Outside,
    Current,
    Folder(usize),
}

#[derive(Default, PartialEq)]
enum Outgoing {
    #[default]
    Idle,
    Dragging,
    Ready,
    Failed,
    Closing,
}

#[derive(Default)]
pub(super) struct Drag {
    pub target: Target,
    outgoing: Outgoing,
}

impl Drag {
    pub(super) fn outgoing(&self) -> bool {
        self.outgoing != Outgoing::Idle
    }

    pub(super) fn closing(&self) -> bool {
        self.outgoing == Outgoing::Closing
    }

    pub(super) fn close(&mut self) {
        self.outgoing = Outgoing::Closing;
    }

    pub(super) fn failed(&mut self) {
        if self.outgoing() && !self.closing() {
            self.outgoing = Outgoing::Failed;
        }
    }

    pub(super) fn ready(&mut self) {
        if self.outgoing == Outgoing::Dragging {
            self.outgoing = Outgoing::Ready;
        }
    }
}

impl App {
    unsafe fn folder_at(&self, point: POINT) -> Option<usize> {
        hit_row(self.controls.list, point)
            .filter(|i| self.entry(*i).is_some_and(remote::Entry::dir))
    }

    pub(super) unsafe fn drop_message(&mut self, hwnd: HWND, msg: u32, lp: LPARAM) -> LRESULT {
        if msg == drop_target::LEAVE {
            self.show_target(hwnd, Target::Outside);
            return 0;
        }
        if self.activity.busy() || self.drag.outgoing() || lp == 0 {
            return 0;
        }
        let Some(dir) = &self.directory else { return 0 };
        match msg {
            drop_target::DRAG => {
                let point = *(lp as *const POINT);
                let target = self
                    .folder_at(point)
                    .map_or(Target::Current, Target::Folder);
                self.show_target(hwnd, target);
                1
            }
            drop_target::DROP => {
                let drop = &mut *(lp as *mut drop_target::Files);
                let target = self
                    .folder_at(drop.point)
                    .and_then(|i| self.entry(i))
                    .map_or_else(
                        || dir.path.clone(),
                        |entry| remote::join(&dir.path, &entry.name),
                    );
                let transfer = match drop.peer.take() {
                    Some(pipe) => Transfer::Receive { pipe, target },
                    None => Transfer::Upload {
                        paths: std::mem::take(&mut drop.paths),
                        target,
                    },
                };
                self.launch_transfer(hwnd, transfer);
                self.activity.busy() as isize
            }
            _ => 0,
        }
    }

    unsafe fn show_target(&mut self, hwnd: HWND, target: Target) {
        if self.drag.target == target {
            return;
        }
        self.drag.target = target;
        match target {
            Target::Folder(index) => {
                if let Some(entry) = self.entry(index) {
                    self.status(&format!("释放以复制到 {}", entry.name), MUTED);
                }
            }
            Target::Current => self.status("释放以复制到当前目录", MUTED),
            Target::Outside => self.directory_status(),
        }
        invalidate(self.controls.list);
        invalidate(hwnd);
    }
}

pub(super) unsafe fn drag_out(hwnd: HWND, cell: &RefCell<App>) {
    if GetAsyncKeyState(VK_LBUTTON as i32) >= 0 {
        return;
    }
    let (base, source, entries) = {
        let Ok(mut app) = cell.try_borrow_mut() else {
            return;
        };
        let Some(dir) = &app.directory else { return };
        if app.activity.busy() || app.drag.outgoing() {
            return;
        }
        let entries = app.selected_entries();
        if entries.is_empty() || entries.iter().any(|entry| !entry.dir() && !entry.file()) {
            return;
        }
        let args = (app.profiles.base.clone(), dir.path.clone(), entries);
        app.drag.outgoing = Outgoing::Dragging;
        app.status("拖到其他轻栈窗口或 Windows 文件夹", MUTED);
        args
    };
    let names = entries.iter().map(|entry| entry.name.clone()).collect();
    let peer_source = source.clone();
    let result = drop_target::drag_files(hwnd, move || {
        let data = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<App>;
        let cell = data.as_ref()?;
        let staged = match Staged::create(&base, &entries) {
            Ok(staged) => staged,
            Err(e) => {
                let mut app = cell.borrow_mut();
                app.drag.failed();
                app.status(&format!("无法准备拖出：{e}"), FAILURE);
                return None;
            }
        };
        {
            let mut app = cell.borrow_mut();
            app.launch_transfer(
                hwnd,
                Transfer::Download {
                    entries: entries.clone(),
                    source: source.clone(),
                    target: staged.folder.clone(),
                },
            );
            if !app.activity.busy() {
                app.drag.failed();
                app.status("无法开始拖出下载。", FAILURE);
                return None;
            }
        }
        await_staging(hwnd, cell, staged)
    });

    let mut app = cell.borrow_mut();
    let outgoing = std::mem::take(&mut app.drag.outgoing);
    if outgoing == Outgoing::Closing {
        PostMessageW(hwnd, WM_CLOSE, 0, 0);
        return;
    }
    app.clear_progress();
    if outgoing != Outgoing::Failed {
        match result {
            Ok(drop_target::Outcome::Peer(pipe)) => {
                app.launch_transfer(
                    hwnd,
                    Transfer::Send {
                        pipe,
                        source: peer_source,
                        names,
                    },
                );
            }
            Ok(drop_target::Outcome::Explorer) => {
                app.status("已交给 Windows 复制", STATUS_TEXT_SUCCESS)
            }
            Ok(drop_target::Outcome::Cancelled) => app.status("已取消拖出", MUTED),
            Err(e) => app.status(&format!("拖出失败：{e}"), FAILURE),
        }
    }
}

unsafe fn await_staging(hwnd: HWND, cell: &RefCell<App>, staged: Staged) -> Option<Staged> {
    loop {
        let mut msg = MSG::default();
        // OLE owns keyboard and mouse input during a drag. Leave those messages
        // queued so a release or Escape during the download reaches its loop.
        while PeekMessageW(&mut msg, hwnd, WM_TIMER, WM_TIMER, PM_REMOVE) != 0 {
            DispatchMessageW(&msg);
        }
        while PeekMessageW(&mut msg, hwnd, WM_CLOSE, WM_CLOSE, PM_REMOVE) != 0 {
            DispatchMessageW(&msg);
        }
        RedrawWindow(
            hwnd,
            std::ptr::null(),
            null_mut(),
            RDW_UPDATENOW | RDW_ALLCHILDREN,
        );
        let app = cell.borrow();
        if app.drag.closing() {
            return None;
        }
        if !app.activity.busy() {
            return (app.drag.outgoing == Outgoing::Ready
                && staged.files.iter().all(|file| file.exists()))
            .then_some(staged);
        }
        drop(app);
        if GetAsyncKeyState(VK_ESCAPE as i32) < 0
            && let Some(stop) = cell.borrow().activity.stop()
        {
            stop.force();
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
}

#[test]
fn closing_a_drag_cannot_be_undone_by_a_late_result() {
    let mut drag = Drag {
        outgoing: Outgoing::Dragging,
        ..Default::default()
    };
    drag.close();
    drag.ready();
    drag.failed();
    assert!(drag.closing());
}
