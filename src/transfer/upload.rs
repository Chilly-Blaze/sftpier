//! Resolve collisions before transferring any data. Never truncate an existing
//! file: stage replacements next to their targets and publish only after success.
use super::{CollisionChoice, Created, Remote, Result, Stop, check_stop, failure, join};
use crate::{
    config::Platform,
    editor::{atomic_replace, digest_with_stop, inspect},
    remote::require_leaf,
    storage::unique_id,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

#[derive(PartialEq, Eq)]
pub(super) struct UploadVersion {
    modified: Option<u64>,
    size: Option<u64>,
    pub mode: Option<u32>,
    hash: [u8; 32],
}

fn snapshot(
    remote: &Remote,
    path: &str,
    stat: &ssh2::FileStat,
    stop: &Stop,
) -> Result<UploadVersion> {
    let input = remote.sftp.open(Path::new(path))?;
    Ok(UploadVersion {
        modified: stat.mtime,
        size: stat.size,
        mode: stat.perm.map(|p| p & 0o777),
        hash: digest_with_stop(input, Some(stop))?,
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
) -> Result<(String, Option<Replacement>)> {
    let meta = fs::symlink_metadata(local)?;
    let mut name = leaf.to_owned();
    loop {
        check_stop(stop)?;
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
            match inspect(remote, &target)? {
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
        match remote.upload_conflict(&name, before.is_some(), meta.is_dir(), stop)? {
            CollisionChoice::Cancel => return Err(failure("传输已取消。")),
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
    created: &mut Vec<Created>,
) -> Result<()> {
    for (index, (stage, item)) in pending.iter().enumerate() {
        check_stop(stop)?;
        let current = inspect(remote, &item.target)?
            .filter(|s| s.is_file())
            .map(|stat| snapshot(remote, &item.target, &stat, stop))
            .transpose()?;
        if current.as_ref() != Some(&item.before) {
            return Err(failure(format!(
                "确认后远端文件已变化，已停止覆盖：{}（已完成 {index} 个替换）",
                item.target
            )));
        }
        check_stop(stop)?;
        if let Err(e) = atomic_replace(&remote.session, stage, &item.target) {
            return Err(failure(format!(
                "无法覆盖 {}，已完成 {index} 个替换。{e}",
                item.target
            )));
        }
        // Never remove a published file during rollback of a later replacement.
        created.retain(|entry| !matches!(entry, Created::Remote(path, _) if path == stage));
    }
    Ok(())
}
