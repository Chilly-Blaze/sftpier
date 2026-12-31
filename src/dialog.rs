//! Modal views. Pages own typed inputs and results, the runtime owns the
//! window and GDI resources. No page stores or dereferences a raw Form pointer.
#![allow(unsafe_op_in_unsafe_fn)]

mod auth;
mod connection;
mod endpoint;
mod jumps;
mod layout;
mod names;
mod probe;
mod runtime;

pub(crate) use connection::profile;
pub(crate) use names::{Collision, collision, name};
pub(crate) use runtime::register_form;
