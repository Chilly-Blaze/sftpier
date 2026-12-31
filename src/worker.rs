//! One owner for a live session and its edit. The window sends commands and
//! consumes events. Neither filesystem operations nor transfers need a HWND.
use crate::{
    config::Profile,
    editor::{Editing, Update},
    monitor::Monitor,
    remote::{Directory, HEARTBEAT, Mutation, Notice, Remote, Result, failure, join},
    transfer::{self, Collision, CollisionChoice, Progress, Stop, Transfer},
};
use std::{
    io,
    path::PathBuf,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant},
};

const EDIT_INTERVAL: Duration = Duration::from_millis(350);

pub enum Command {
    Browse(String),
    Open {
        directory: String,
        name: String,
    },
    FinishEdit,
    ResolveEdit(Option<String>),
    KeepEdit,
    Mutate {
        directory: String,
        action: Mutation,
    },
    Transfer {
        current: String,
        transfer: Transfer,
        stop: Stop,
    },
}

pub enum Event {
    Ready(Directory, Monitor),
    Connection(bool),
    Browsed(Directory),
    Changed {
        directory: Directory,
        name: String,
        action: &'static str,
    },
    Progress(Progress),
    Deleting(String),
    UploadConflict {
        name: String,
        overwrite: bool,
        directory: bool,
        reply: Sender<CollisionChoice>,
    },
    OpenCancelled,
    EditOpened(String),
    EditSaved(String),
    EditFinished(String),
    EditFailed(String),
    EditConflict(String, bool),
    EditKept(String),
    Transferred {
        count: usize,
        directory: Option<Directory>,
    },
    MutationFailed {
        directory: Option<Directory>,
        message: String,
    },
    Failed(String),
}

pub struct Worker {
    pub profile: Profile,
    pub commands: Sender<Command>,
    pub events: Receiver<Event>,
}

impl Worker {
    pub fn connect(profile: Profile, base: PathBuf) -> Self {
        let (commands, inbox) = mpsc::channel();
        let (outbox, events) = mpsc::channel();
        let worker = Self {
            profile: profile.clone(),
            commands,
            events,
        };
        thread::spawn(move || match Session::open(profile, base, &outbox) {
            Ok(session) => session.serve(inbox),
            Err(e) => {
                let _ = outbox.send(Event::Failed(e.to_string()));
            }
        });
        worker
    }
}

struct Session<'a> {
    remote: Remote,
    base: PathBuf,
    editing: Option<Editing>,
    outbox: &'a Sender<Event>,
}

impl<'a> Session<'a> {
    fn open(profile: Profile, base: PathBuf, outbox: &'a Sender<Event>) -> Result<Self> {
        let mut remote = Remote::connect(&profile, &base)?;
        let directory = remote
            .browse(&profile.path)
            .map_err(|e| failure(format!("无法打开默认路径 {}：{e}", profile.path)))?;
        let channel = outbox.clone();
        remote.observe(move |notice| {
            let event = match notice {
                Notice::Connection(connected) => Event::Connection(connected),
                Notice::Deleting(message) => Event::Deleting(message),
            };
            let _ = channel.send(event);
        });
        let monitor = Monitor::start(profile, base.clone(), directory.platform);
        outbox
            .send(Event::Ready(directory, monitor))
            .map_err(|_| failure("窗口已关闭。"))?;
        Ok(Self {
            remote,
            base,
            editing: None,
            outbox,
        })
    }

    fn serve(mut self, inbox: Receiver<Command>) {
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
                    && self.outbox.send(event).is_err()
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

    fn poll_edit(&mut self) -> Option<Event> {
        match self.editing.as_mut()?.poll(&mut self.remote) {
            Update::Waiting => None,
            Update::Saved(name) => Some(Event::EditSaved(name)),
            Update::Conflict(name, overwrite) => Some(Event::EditConflict(name, overwrite)),
            Update::Failed(message) => Some(Event::EditFailed(message)),
            Update::Finished(name) => {
                self.editing = None;
                Some(Event::EditFinished(name))
            }
        }
    }

    fn handle(&mut self, command: Command) -> Option<Event> {
        // Transfers bind their cancellation socket before checking the session.
        // Local editor commands must also work while the server is offline.
        if matches!(
            command,
            Command::Browse(_) | Command::Open { .. } | Command::Mutate { .. }
        ) && let Err(e) = self.remote.ensure_connected()
        {
            return Some(Event::Failed(format!("重新连接失败：{e}")));
        }
        Some(match command {
            Command::ResolveEdit(name) => {
                self.editing.as_mut()?.resolve(name);
                return None;
            }
            Command::FinishEdit => {
                self.editing.as_mut()?.finish();
                return None;
            }
            Command::KeepEdit => Event::EditKept(self.editing.take()?.location()),
            Command::Open { directory, name } => {
                if self.editing.is_some() {
                    return None;
                }
                self.open_file(&directory, name)
            }
            Command::Browse(path) => match self.remote.browse(&path) {
                Ok(dir) => Event::Browsed(dir),
                Err(e) => Event::Failed(format!("无法打开 {path}：{e}")),
            },
            Command::Mutate { directory, action } => self.mutate(&directory, action),
            Command::Transfer {
                current,
                transfer,
                stop,
            } => self.transfer(&current, transfer, &stop),
        })
    }

    fn open_file(&mut self, directory: &str, name: String) -> Event {
        match Editing::start(
            &self.remote,
            &self.base,
            join(directory, &name),
            name.clone(),
        ) {
            Ok(edit) => {
                self.editing = Some(edit);
                Event::EditOpened(name)
            }
            Err(e)
                if e.downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::Interrupted) =>
            {
                Event::OpenCancelled
            }
            Err(e) => Event::Failed(format!("打开失败：{e}")),
        }
    }

    fn mutate(&mut self, directory: &str, action: Mutation) -> Event {
        let deleting = matches!(action, Mutation::Delete(_));
        match self.remote.mutate(directory, action) {
            Ok((name, action)) => match self.remote.browse(directory) {
                Ok(directory) => Event::Changed {
                    directory,
                    name,
                    action,
                },
                Err(e) => Event::Failed(format!("{action} {name}，刷新失败：{e}")),
            },
            Err(e) if deleting => Event::MutationFailed {
                directory: self.remote.browse(directory).ok(),
                message: format!("删除中断，部分项目可能已删除：{e}"),
            },
            Err(e) => Event::Failed(format!("远程操作失败：{e}")),
        }
    }

    fn transfer(&mut self, current: &str, transfer: Transfer, stop: &Stop) -> Event {
        let outbox = self.outbox;
        let result = transfer::run(
            &mut self.remote,
            transfer,
            stop,
            |progress| {
                let _ = outbox.send(Event::Progress(progress));
            },
            &mut |collision| upload_conflict(outbox, collision, stop),
        );
        match result {
            Ok(count) => Event::Transferred {
                count,
                directory: if stop.cancelled() {
                    None
                } else {
                    self.remote.browse(current).ok()
                },
            },
            Err(e) => Event::Failed(e.to_string()),
        }
    }
}

fn upload_conflict(
    events: &Sender<Event>,
    collision: Collision,
    stop: &Stop,
) -> Result<CollisionChoice> {
    let (reply, answer) = mpsc::channel();
    events
        .send(Event::UploadConflict {
            name: collision.name.into(),
            overwrite: collision.overwrite,
            directory: collision.directory,
            reply,
        })
        .map_err(|_| failure("传输已取消。"))?;
    loop {
        stop.check()?;
        match answer.recv_timeout(Duration::from_millis(100)) {
            Ok(choice) => return Ok(choice),
            Err(RecvTimeoutError::Disconnected) => return Err(failure("传输已取消。")),
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_the_ui_or_cancelling_releases_a_waiting_upload() {
        for cancelled in [false, true] {
            let (tx, rx) = mpsc::channel();
            let stop = Stop::default();
            thread::scope(|scope| {
                let reply = scope.spawn(|| {
                    upload_conflict(
                        &tx,
                        Collision {
                            name: "file",
                            overwrite: true,
                            directory: false,
                        },
                        &stop,
                    )
                });
                let event = rx.recv_timeout(Duration::from_secs(2)).unwrap();
                assert!(matches!(
                    event,
                    Event::UploadConflict {
                        overwrite: true,
                        ..
                    }
                ));
                if cancelled {
                    stop.cancel();
                } else {
                    drop(event);
                }
                assert!(reply.join().unwrap().is_err());
            });
        }
    }
}
