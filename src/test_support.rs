//! Synthetic credentials, directories and the non-interactive transfer policy
//! are available to the test binary only.
use crate::{
    config::{Endpoint, Login, Platform, Profile},
    remote::{Remote, Result, failure},
    storage::unique_id,
    transfer::{self, Progress, Stop, Transfer},
};
use std::{fs, path::PathBuf};
use zeroize::Zeroizing;

pub(crate) fn sandbox() -> Result<PathBuf> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(".work")
        .join(unique_id());
    fs::create_dir_all(&path)?;
    Ok(path)
}

pub(crate) fn profile() -> Result<Profile> {
    login(Zeroizing::new("loopback-fixture".into()))
}

pub(crate) fn login(login: impl Into<Login>) -> Result<Profile> {
    Ok(Profile::new(
        "fixture".into(),
        Endpoint::new(
            "127.0.0.1".into(),
            std::env::var("SFTPIER_FIXTURE_PORT")?.parse()?,
            "fixture".into(),
            login,
            None,
        )?,
        "/".into(),
        Platform::Linux,
    )?)
}

pub(crate) fn run(
    remote: &mut Remote,
    transfer: Transfer,
    stop: &Stop,
    report: impl FnMut(Progress),
) -> Result<usize> {
    transfer::run(remote, transfer, stop, report, &mut |collision| {
        Err(failure(format!("目标已存在：{}", collision.name)))
    })
}
