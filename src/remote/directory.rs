//! Path resolution and listings. Display may skip invalid records, bulk copies
//! and deletion explicitly reject a listing containing skipped names.
use super::{Platform, Remote, Result, failure, path::drive, windows_path};
use crate::filename::valid_leaf;
use ssh2::{ErrorCode, FileStat, OpenFlags, OpenType};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub stat: FileStat,
}

impl Entry {
    pub fn dir(&self) -> bool {
        self.stat.is_dir()
    }
    pub fn file(&self) -> bool {
        self.stat.is_file()
    }

    pub fn file_size(&self) -> Option<u64> {
        if self.file() { self.stat.size } else { None }
    }
}

#[derive(Debug)]
pub struct Directory {
    pub path: String,
    pub entries: Vec<Entry>,
    pub skipped: usize,
    pub platform: Platform,
}

impl Remote {
    pub(crate) fn browse(&mut self, path: &str) -> Result<Directory> {
        // Invalid UTF-8 panics in upstream ssh2, and yields an empty path
        // in the package-local build. Neither is a usable remote path.
        let resolved = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.sftp.realpath(Path::new(path))
        })) {
            Ok(Ok(path)) if !path.as_os_str().is_empty() => path,
            Ok(Err(error)) => return Err(error.into()),
            _ => return Err(failure("服务器返回的远程路径无法以 UTF-8 表示。")),
        };
        // Older profiles have no platform field, so also recognize a drive path
        // when the server itself returns one without a leading slash.
        let raw = resolved.to_str().unwrap_or_default();
        let platform = if drive(raw) {
            Platform::Windows
        } else {
            self.platform
        };
        let normalized;
        let path = if platform == Platform::Windows {
            normalized = windows_path(raw);
            normalized.as_str()
        } else {
            raw
        };
        let path = Some(path)
            .filter(|s| s.starts_with('/') && !s.contains(['\\', '\0']))
            .ok_or_else(|| failure("服务器返回了无效的绝对路径。"))?;
        let trimmed = path.trim_end_matches('/');
        let path = if trimmed.is_empty() {
            "/".into()
        } else if platform == Platform::Windows {
            windows_path(trimmed)
        } else {
            trimmed.into()
        };
        let (entries, skipped) = self.entries(&path)?;
        self.platform = platform;
        Ok(Directory {
            path,
            entries,
            skipped,
            platform,
        })
    }

    pub(crate) fn exclusive(&self, path: &str, mode: i32) -> Result<ssh2::File> {
        Ok(self.sftp.open_mode(
            path,
            OpenFlags::WRITE | OpenFlags::EXCLUSIVE,
            mode,
            OpenType::File,
        )?)
    }

    pub(crate) fn entries(&self, path: &str) -> Result<(Vec<Entry>, usize)> {
        let (mut entries, skipped) = self.entries_checked(path, &mut || Ok(()))?;
        entries.sort_by(|a, b| {
            b.dir()
                .cmp(&a.dir())
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok((entries, skipped))
    }

    pub(super) fn entries_checked(
        &self,
        path: &str,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<(Vec<Entry>, usize)> {
        let mut handle = self.sftp.opendir(Path::new(path))?;
        let mut entries = Vec::new();
        let mut skipped = 0;
        loop {
            check()?;
            // ssh2 consumes an entry before converting its bytes to a Windows PathBuf.
            // A non-UTF-8 name may panic during conversion. Continue with the next entry.
            let item = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle.readdir()));
            let (name, stat) = match item {
                Ok(Ok(item)) => item,
                Ok(Err(e))
                    if e.code() == ErrorCode::Session(-16) && e.message() == "no more files" =>
                {
                    break;
                }
                Ok(Err(e)) => return Err(e.into()),
                Err(_) => {
                    skipped += 1;
                    continue;
                }
            };
            let name = name.to_str().unwrap_or_default();
            if matches!(name, "." | "..") {
                continue;
            }
            if !valid_leaf(name) {
                skipped += 1;
                continue;
            }
            entries.push(Entry {
                name: name.to_owned(),
                stat,
            });
        }
        Ok((entries, skipped))
    }
}
