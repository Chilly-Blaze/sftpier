//! The command loop schedules keepalives and coalesces editor polls without
//! completing an unrelated foreground request.
use super::{Command, Completion, Event, Request, transfer};
use crate::{
    config::Profile,
    editor::{Editing, Update},
    monitor::Monitor,
    remote::{HEARTBEAT, Mutation, Remote, Result, failure, join},
};
use std::{
    io,
    path::PathBuf,
    sync::mpsc::{Receiver, RecvTimeoutError, Sender},
    time::{Duration, Instant},
};

const EDIT_INTERVAL: Duration = Duration::from_millis(350);

pub(super) struct Session<'a> {
    remote: Remote,
    base: PathBuf,
    editing: Option<Editing>,
    outbox: &'a Sender<Event>,
}

impl<'a> Session<'a> {
    pub(super) fn open(profile: Profile, base: PathBuf, outbox: &'a Sender<Event>) -> Result<Self> {
        let mut remote = Remote::connect(&profile, &base)?;
        let directory = remote
            .browse(&profile.path)
            .map_err(|e| failure(format!("无法打开默认路径 {}：{e}", profile.path)))?;
        let channel = outbox.clone();
        remote.observe(move |notice| {
            let _ = channel.send(Event::Remote(notice));
        });
        let monitor = Monitor::start(profile, base.clone(), directory.platform);
        outbox
            .send(Event::Completed(Completion::Ready(directory, monitor)))
            .map_err(|_| failure("窗口已关闭。"))?;
        Ok(Self {
            remote,
            base,
            editing: None,
            outbox,
        })
    }

    pub(super) fn serve(mut self, inbox: Receiver<Command>) {
        let mut heartbeat = Instant::now();
        let mut last_poll = heartbeat;
        loop {
            if heartbeat.elapsed() >= HEARTBEAT {
                self.remote.maintain();
                heartbeat = Instant::now();
            }
            if self.editing.is_some() && last_poll.elapsed() >= EDIT_INTERVAL {
                last_poll = Instant::now();
                if let Some(event) = self.poll_edit()
                    && self.outbox.send(Event::Edit(event)).is_err()
                {
                    break;
                }
            }
            let mut wait = HEARTBEAT.saturating_sub(heartbeat.elapsed());
            if self.editing.is_some() {
                wait = wait.min(EDIT_INTERVAL.saturating_sub(last_poll.elapsed()));
            }
            let command = match inbox.recv_timeout(wait) {
                Ok(command) => command,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            if let Some(event) = self.handle(command)
                && self.outbox.send(event).is_err()
            {
                break;
            }
        }
    }

    fn poll_edit(&mut self) -> Option<Update> {
        let event = self.editing.as_mut()?.poll(&mut self.remote)?;
        if matches!(event, Update::Finished(_)) {
            self.editing = None;
        }
        Some(event)
    }

    fn handle(&mut self, command: Command) -> Option<Event> {
        // An editor can be closed or kept even while the server is offline.
        match command {
            Command::Request(request) => return Some(Event::Completed(self.execute(request))),
            Command::ResolveEdit(name) => self.editing.as_mut()?.resolve(name),
            Command::FinishEdit => self.editing.as_mut()?.finish(),
            Command::KeepEdit => {
                return Some(Event::Edit(self.editing.take()?.keep()));
            }
        }
        None
    }

    fn execute(&mut self, request: Request) -> Completion {
        // Transfers bind their cancellation socket before checking the session.
        if !matches!(request, Request::Transfer { .. })
            && let Err(e) = self.remote.ensure_connected()
        {
            return Completion::Failed(format!("重新连接失败：{e}"));
        }
        match request {
            Request::Open { directory, name } => {
                if self.editing.is_some() {
                    Completion::OpenCancelled
                } else {
                    self.open_file(&directory, name)
                }
            }
            Request::Browse(path) => match self.remote.browse(&path) {
                Ok(dir) => Completion::Browsed(dir),
                Err(e) => Completion::Failed(format!("无法打开 {path}：{e}")),
            },
            Request::Mutate { directory, action } => self.mutate(&directory, action),
            Request::Transfer {
                current,
                transfer,
                stop,
            } => transfer::run(&mut self.remote, self.outbox, &current, transfer, &stop),
        }
    }

    fn open_file(&mut self, directory: &str, name: String) -> Completion {
        match Editing::start(
            &self.remote,
            &self.base,
            join(directory, &name),
            name.clone(),
        ) {
            Ok(edit) => {
                self.editing = Some(edit);
                Completion::EditOpened(name)
            }
            Err(e)
                if e.downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::Interrupted) =>
            {
                Completion::OpenCancelled
            }
            Err(e) => Completion::Failed(format!("打开失败：{e}")),
        }
    }

    fn mutate(&mut self, directory: &str, action: Mutation) -> Completion {
        let deleting = matches!(action, Mutation::Delete(_));
        match self.remote.mutate(directory, action) {
            Ok((name, action)) => match self.remote.browse(directory) {
                Ok(directory) => Completion::Changed {
                    directory,
                    name,
                    action,
                },
                Err(e) => Completion::Failed(format!("{action} {name}，刷新失败：{e}")),
            },
            Err(e) if deleting => Completion::MutationFailed {
                directory: self.remote.browse(directory).ok(),
                message: format!("删除中断，部分项目可能已删除：{e}"),
            },
            Err(e) => Completion::Failed(format!("远程操作失败：{e}")),
        }
    }
}
