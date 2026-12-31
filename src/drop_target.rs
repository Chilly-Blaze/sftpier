//! Windows OLE drag and drop. A peer offer contains only a random pipe ID.
//! Explorer paths are materialized lazily and live with the IDataObject.
#![allow(unsafe_op_in_unsafe_fn)]

mod com;
mod medium;
mod pipe;
mod source;
mod staging;
mod target;

#[cfg(test)]
pub(crate) use pipe::test_pipe;
pub(crate) use source::{Outcome, drag_files};
pub(crate) use staging::Staged;
pub(crate) use target::Registration;

use std::{fs::File, path::PathBuf};
use windows_sys::Win32::Foundation::POINT;

/// OLE calls the registered target synchronously on its owning UI thread.
pub(crate) enum Event {
    Over(POINT),
    Leave,
    Drop { point: POINT, payload: Payload },
}

pub(crate) enum Payload {
    Paths(Vec<PathBuf>),
    Peer(File),
}
