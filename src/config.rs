//! Connection profiles and host trust share one cross-process data lock.
mod hosts;
mod migration;
mod profile;
mod secret;
mod store;
#[cfg(test)]
mod tests;

pub(crate) use hosts::HostPolicy;
#[cfg(test)]
pub(crate) use hosts::known_hosts;
pub(crate) use profile::{Endpoint, Login, Platform, Profile};
pub(crate) use store::{Destination, Profiles};

use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io,
    path::Path,
};

type Extensions = BTreeMap<String, serde_json::Value>;

// Serialize read-modify-replace across windows, including first-use host pins.
fn data_lock(base: &Path) -> io::Result<File> {
    fs::create_dir_all(base)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(base.join("instance.lock"))?;
    lock.lock()?;
    Ok(lock)
}
