//! Resolve collisions before transferring any data. Never truncate an existing
//! file: stage replacements next to their targets and publish only after success.
use super::{Collision, CollisionChoice, Resolve, Stop, cleanup::Journal};
use crate::{
    config::Platform,
    filename::require_leaf,
    remote::{Remote, Result, Version, failure, join},
    storage::unique_id,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

#[derive(PartialEq, Eq)]
pub(super) struct UploadVersion {
    version: Version,
    pub mode: Option<u32>,
}

fn snapshot(
    remote: &Remote,
    path: &str,
    stat: &ssh2::FileStat,
    stop: &Stop,
) -> Result<UploadVersion> {
    Ok(UploadVersion {
        version: remote.version(path, Some(stat), &|| stop.check())?,
        mode: stat.perm.map(|p| p & 0o777),
    })
}

pub(super) struct Replacement {
    pub target: String,
    pub before: UploadVersion,
}
pub(super) type Replacements = BTreeMap<String, Replacement>;

pub(super) fn destination(
    remote: &Remote,
    directory: &str,
    leaf: &str,
    local: &Path,
    names: &mut BTreeSet<String>,
    stop: &Stop,
    resolve: &mut Resolve,
) -> Result<(String, Option<Replacement>)> {
    let meta = fs::symlink_metadata(local)?;
    let mut name = leaf.to_owned();
    loop {
        stop.check()?;
        require_leaf(&name)?;
        let target = join(directory, &name);
        let id = if remote.platform == Platform::Windows {
            name.to_lowercase()
        } else {
            name.clone()
        };
        let reserved = names.contains(&id);
        let before = {
            // Release the snapshot lock before waiting for the user.
            let _snapshot = remote.locks()?.read_file(&target).lock()?;
            match remote.inspect(&target)? {
                None if !reserved => {
                    names.insert(id);
                    return Ok((target, None));
                }
                Some(stat) if !reserved && meta.is_file() && stat.is_file() => {
                    match snapshot(remote, &target, &stat, stop) {
                        Ok(version) => Some(version),
                        // A write-only destination can still be renamed on upload.
                        Err(e)
                            if e.downcast_ref::<ssh2::Error>()
                                .is_some_and(|e| e.code() == ssh2::ErrorCode::SFTP(3)) =>
                        {
                            None
                        }
                        Err(e) => return Err(e),
                    }
                }
                _ => None,
            }
        };
        match resolve(Collision {
            name: &name,
            overwrite: before.is_some(),
            directory: meta.is_dir(),
        })? {
            CollisionChoice::Cancel => return Err(super::failure::cancelled()),
            CollisionChoice::Rename(next) => name = next,
            CollisionChoice::Overwrite => {
                let before = before.ok_or_else(|| failure("只能覆盖普通文件。"))?;
                names.insert(id);
                let stage = join(directory, &format!(".sftpier-{}.pending", unique_id()));
                return Ok((stage, Some(Replacement { target, before })));
            }
        }
    }
}

pub(super) fn publish(
    remote: &Remote,
    pending: &Replacements,
    stop: &Stop,
    journal: &mut Journal,
) -> Result<()> {
    for (index, (stage, item)) in pending.iter().enumerate() {
        stop.check()?;
        let current = remote
            .inspect(&item.target)?
            .filter(|s| s.is_file())
            .map(|stat| snapshot(remote, &item.target, &stat, stop))
            .transpose()?;
        if current.as_ref() != Some(&item.before) {
            return Err(failure(format!(
                "确认后远端文件已变化，已停止覆盖：{}（已完成 {index} 个替换）",
                item.target
            )));
        }
        stop.check()?;
        if let Err(e) = remote.replace(stage, &item.target) {
            return Err(failure(format!(
                "无法覆盖 {}，已完成 {index} 个替换。{e}",
                item.target
            )));
        }
        // Never remove a published file during rollback of a later replacement.
        journal.published(stage);
    }
    Ok(())
}
