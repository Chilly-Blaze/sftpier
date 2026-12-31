//! Timestamps and permissions for the local Windows filesystem.
use crate::remote::Result;
use ssh2::FileStat;
use std::{
    fs::{self, FileTimes, OpenOptions},
    io,
    path::Path,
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
