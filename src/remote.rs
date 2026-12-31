//! SSH and SFTP boundary. This module does not own windows, worker commands,
//! editing state or any transfer strategy.
mod auth;
pub(crate) mod command;
pub(crate) mod control;
mod directory;
pub(crate) mod exec;
mod jump;
mod key;
mod locks;
mod mutation;
mod path;
mod publication;
mod remove;
mod session;
#[cfg(test)]
mod tests;
mod walk;

pub(crate) use crate::config::HostPolicy;
pub(crate) use auth::{authenticate, authenticated_session, default_key, dial};
pub(crate) use directory::{Directory, Entry};
pub(crate) use mutation::{Mutation, NewEntry};
pub(crate) use path::{join, parent, windows_path};
pub(crate) use publication::{Stamp, Version, pending_path};
pub(crate) use session::{HEARTBEAT, probe};
pub(crate) use walk::{MetadataSource, check_depth};

use crate::config::{Platform, Profile};
use ssh2::{ErrorCode, Session, Sftp};
use std::{cell::Cell, error::Error, io, path::PathBuf};

pub type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

pub fn failure(message: impl Into<String>) -> Box<dyn Error + Send + Sync> {
    io::Error::other(message.into()).into()
}

fn is_missing(error: &ssh2::Error) -> bool {
    matches!(error.code(), ErrorCode::SFTP(2 | 10))
}

pub(crate) enum Notice {
    Connection(bool),
    Deleting(String),
}

pub struct Remote {
    pub(crate) sftp: Sftp,
    pub(crate) session: Session,
    pub(crate) platform: Platform,
    pub(crate) profile: Profile,
    base: PathBuf,
    interrupted: Cell<bool>,
    notify: Option<Box<dyn Fn(Notice) + Send>>,
}

impl Remote {
    pub(crate) fn observe(&mut self, notify: impl Fn(Notice) + Send + 'static) {
        self.notify = Some(Box::new(notify));
    }

    fn announce(&self, notice: Notice) {
        if let Some(notify) = &self.notify {
            notify(notice);
        }
    }
}
