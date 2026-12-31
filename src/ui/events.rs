//! Single boundary between the asynchronous worker and native controls.
//! A notification never releases the foreground request.
use super::{Activity, App};
use crate::{
    dialog,
    remote::Notice,
    transfer::{FailureKind, Stop},
    win::*,
    worker::{Command, Completion, Event, Request},
};
use std::sync::mpsc::TryRecvError;
use windows_sys::Win32::Foundation::HWND;

impl App {
    pub(super) unsafe fn request(&mut self, request: Request) -> bool {
        if self.activity.busy() {
            return false;
        }
        let Some(worker) = &self.session else {
            return false;
        };
        let activity = match &request {
            Request::Transfer { stop, .. } => Activity::Transfer(stop.clone()),
            _ => Activity::Request,
        };
        if worker.commands.send(Command::Request(request)).is_err() {
            return false;
        }
        self.activity = activity;
        self.selection_changed();
        true
    }

    pub(super) unsafe fn poll(&mut self, hwnd: HWND) {
        if let Some(update) = self
            .monitor
            .as_ref()
            .and_then(|m| m.updates.try_iter().last())
        {
            self.render_metrics(update);
        }
        let Some(worker) = &self.session else { return };
        match worker.events.try_recv() {
            Ok(event) => self.receive(hwnd, event),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.drag.failed();
                self.leave_session(hwnd);
                self.status("SSH 会话已结束。", FAILURE);
            }
        }
    }

    unsafe fn receive(&mut self, hwnd: HWND, event: Event) {
        match event {
            Event::Completed(result) => self.completed(hwnd, result),
            Event::Edit(event) => self.edit_event(hwnd, event),
            Event::Progress(progress) => self.progress(progress),
            Event::Remote(Notice::Deleting(message)) => self.status(&message, MUTED),
            Event::Remote(Notice::Connection(connected)) => {
                self.terminal.set_connected(hwnd, connected);
                self.layout(hwnd);
                self.directory_status();
            }
            Event::UploadConflict {
                name,
                overwrite,
                directory,
                reply,
            } => {
                if !self.activity.stop().is_some_and(Stop::cancelled) {
                    let choice = dialog::collision(
                        hwnd,
                        &name,
                        overwrite,
                        dialog::Collision::Upload { directory },
                    );
                    let _ = reply.send(choice);
                }
            }
        }
    }

    unsafe fn completed(&mut self, hwnd: HWND, result: Completion) {
        self.activity = Activity::Idle;
        match result {
            Completion::Ready(dir, monitor) => {
                self.directory = Some(dir);
                self.monitor = Some(monitor);
                self.render_metrics(crate::monitor::Status::Collecting);
                self.switch(hwnd);
                self.render_directory();
                #[cfg(feature = "verify-ui")]
                if let Some(scenario) = self.scenario.take() {
                    self.verify_ready(hwnd, &scenario.view);
                }
            }
            Completion::Browsed(dir) => self.browsed(hwnd, dir),
            Completion::Changed {
                directory,
                name,
                action,
            } => self.changed(directory, &name, action),
            Completion::Transferred { count, directory } => self.transferred(count, directory),
            Completion::OpenCancelled => self.directory_status(),
            Completion::EditOpened(name) => self.edit_opened(hwnd, name),
            Completion::MutationFailed { directory, message } => {
                if let Some(dir) = directory {
                    self.directory = Some(dir);
                    self.render_directory();
                }
                self.operation_failed(hwnd, &message);
            }
            Completion::TransferFailed(kind, message) => {
                self.drag.failed();
                self.clear_progress();
                match kind {
                    FailureKind::Failed => self.operation_failed(hwnd, &message),
                    FailureKind::Cancelled => {
                        self.status(message.lines().next().unwrap_or("传输已取消。"), MUTED)
                    }
                    FailureKind::CancelledWithLeftovers => {
                        self.status("传输已取消 · 有暂存待清理", MUTED)
                    }
                }
                self.transfer.detail = Some(message);
            }
            Completion::Failed(message) => {
                if self.directory.is_none() {
                    self.session = None;
                }
                self.operation_failed(hwnd, &message);
            }
        }
        self.selection_changed();
    }

    unsafe fn operation_failed(&self, hwnd: HWND, message: &str) {
        self.status(message.lines().next().unwrap_or("操作失败"), FAILURE);
        error(hwnd, message);
    }
}
