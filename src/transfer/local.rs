//! Names, metadata and staging rules for the local Windows filesystem.
use crate::remote::{Result, failure, valid_leaf};
use ssh2::FileStat;
use std::{
    fs::{self, FileTimes, OpenOptions},
    io,
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

pub(super) fn timestamp(time: io::Result<std::time::SystemTime>) -> Option<u64> {
    time.ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

pub(super) fn mode(meta: &fs::Metadata) -> u32 {
    if meta.is_dir() {
        0o755
    } else if meta.permissions().readonly() {
        0o444
    } else {
        0o644
    }
}

pub fn local_child(parent: &Path, name: &str) -> Result<PathBuf> {
    if !valid_windows_leaf(name) {
        return Err(failure(format!("该远程名称无法在 Windows 中保存：{name}")));
    }
    Ok(parent.join(name))
}

pub(super) fn valid_windows_leaf(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "AUX" | "CON" | "NUL" | "PRN" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|s| {
            matches!(
                s,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    });
    valid_leaf(name)
        && !reserved
        && !name.ends_with(['.', ' '])
        && !name
            .chars()
            .any(|c| c < ' ' || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
}

pub(super) fn set_windows_attributes(path: &Path, stat: &FileStat) -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES,
    };
    let file = OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let mut times = FileTimes::new();
    if let Some(time) = stat
        .atime
        .and_then(|s| UNIX_EPOCH.checked_add(Duration::from_secs(s)))
    {
        times = times.set_accessed(time);
    }
    if let Some(time) = stat
        .mtime
        .and_then(|s| UNIX_EPOCH.checked_add(Duration::from_secs(s)))
    {
        times = times.set_modified(time);
    }
    file.set_times(times)?;
    if stat.is_file() && stat.perm.is_some_and(|mode| mode & 0o222 == 0) {
        let mut permissions = file.metadata()?.permissions();
        permissions.set_readonly(true);
        file.set_permissions(permissions)?;
    }
    Ok(())
}

// This module targets Windows, where clearing FILE_ATTRIBUTE_READONLY leaves the ACL intact.
#[allow(clippy::permissions_set_readonly_false)]
pub(super) fn remove_local_file(path: &Path) -> io::Result<()> {
    let mut permissions = fs::metadata(path)?.permissions();
    if permissions.readonly() {
        permissions.set_readonly(false);
        fs::set_permissions(path, permissions)?;
    }
    fs::remove_file(path)
}

pub fn remove_staging(path: &Path) {
    if fs::remove_dir_all(path).is_ok() {
        return;
    }
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            let child = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                remove_staging(&child);
            } else {
                let _ = remove_local_file(&child);
            }
        }
        let _ = fs::remove_dir(path);
    }
}
