//! Typed commands and events shared with the UI. The session thread is the
//! only owner of the SSH connection and the active working copy.
mod session;
#[cfg(test)]
mod tests;
mod transfer;

use crate::{
    config::Profile,
    editor::Update,
    monitor::Monitor,
    remote::{Directory, Mutation, Notice},
    transfer::{CollisionChoice, FailureKind, Progress, Stop, Transfer},
};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
    thread,
};

pub enum Command {
    Request(Request),
    FinishEdit,
    ResolveEdit(Option<String>),
    KeepEdit,
}

pub enum Request {
    Browse(String),
    Open {
        directory: String,
        name: String,
    },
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

/// Only Completed releases the foreground request. Notifications (including
/// edit results) can arrive while the window is waiting for a different job.
pub enum Event {
    Completed(Completion),
    Edit(Update),
    Remote(Notice),
    Progress(Progress),
    UploadConflict {
        name: String,
        overwrite: bool,
        directory: bool,
        reply: Sender<CollisionChoice>,
    },
}

pub enum Completion {
    Ready(Directory, Monitor),
    Browsed(Directory),
    Changed {
        directory: Directory,
        name: String,
        action: &'static str,
    },
    OpenCancelled,
    EditOpened(String),
    Transferred {
        count: usize,
        directory: Option<Directory>,
    },
    TransferFailed(FailureKind, String),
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
        thread::spawn(
            move || match session::Session::open(profile, base, &outbox) {
                Ok(session) => session.serve(inbox),
                Err(e) => {
                    let _ = outbox.send(Event::Completed(Completion::Failed(e.to_string())));
                }
            },
        );
        worker
    }
}
