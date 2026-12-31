//! Coordinate file operations between windows sharing the user's data directory.
//! The authenticated host key also covers aliases and different jump routes.
use super::{Platform, Remote, Result, failure};
use sha2::{Digest, Sha256};
use ssh2::HashType;
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
};
use windows_sys::Win32::{
    Foundation::ERROR_LOCK_VIOLATION,
    Storage::FileSystem::{
        FILE_SHARE_READ, FILE_SHARE_WRITE, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY,
        LockFileEx,
    },
    System::IO::OVERLAPPED,
};

pub(crate) struct Locks<'a> {
    base: &'a Path,
    host: &'a [u8],
    platform: Platform,
    ranges: BTreeMap<u64, bool>,
}

impl Remote {
    pub(crate) fn locks(&self) -> Result<Locks<'_>> {
        Ok(Locks {
            base: &self.base,
            host: self
                .session
                .host_key_hash(HashType::Sha256)
                .ok_or_else(|| failure("无法获取服务器指纹。"))?,
            platform: self.platform,
            ranges: BTreeMap::new(),
        })
    }
}

impl Locks<'_> {
    pub(crate) fn read_file(&mut self, path: &str) -> &mut Self {
        self.remote(path, false)
    }

    // Reserve the whole subtree for recursive operations, including scans.
    pub(crate) fn tree(&mut self, path: &str) -> &mut Self {
        self.remote(path, true)
    }

    fn remote(&mut self, path: &str, exclusive: bool) -> &mut Self {
        if self.platform == Platform::Windows {
            self.add(
                self.host,
                &super::windows_path(path).to_lowercase(),
                exclusive,
            );
        } else {
            self.add(self.host, path, exclusive);
        }
        self
    }

    pub(crate) fn local_tree(&mut self, path: &Path) -> Result<&mut Self> {
        // The destination need not exist. Resolve aliases of its parent directory.
        let absolute = std::path::absolute(path)?;
        let Some((parent, leaf)) = absolute.parent().zip(absolute.file_name()) else {
            return Err(failure("无法传输本地根目录。"));
        };
        let path = parent.canonicalize()?.join(leaf);
        self.add(
            b"local",
            &path.to_string_lossy().replace('\\', "/").to_lowercase(),
            true,
        );
        Ok(self)
    }

    fn add(&mut self, namespace: &[u8], path: &str, mut exclusive: bool) {
        // Shared ancestors let siblings proceed but exclude a rename/delete
        // of any containing directory. Deduplicate before taking any locks.
        let mut path = path.trim_end_matches('/');
        while !path.is_empty() {
            let hash = Sha256::new()
                .chain_update(namespace)
                .chain_update(path)
                .finalize();
            let offset = u64::from_le_bytes(hash[..8].try_into().unwrap()) >> 1;
            *self.ranges.entry(offset).or_default() |= exclusive;
            let Some((parent, _)) = path.rsplit_once('/') else {
                break;
            };
            path = parent;
            exclusive = false;
        }
    }

    pub(crate) fn lock(&self) -> Result<File> {
        self.try_lock()?
            .ok_or_else(|| failure("其他窗口正在操作该文件或目录，请稍后重试。"))
    }

    pub(crate) fn try_lock(&self) -> io::Result<Option<File>> {
        // Byte ranges can lie beyond EOF. A single empty file suffices and
        // closing this handle releases the whole set, including partial attempts.
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(self.base.join("operations.lock"))?;
        for (&offset, &exclusive) in &self.ranges {
            let mut position = OVERLAPPED::default();
            position.Anonymous.Anonymous.Offset = offset as u32;
            position.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
            let mut flags = LOCKFILE_FAIL_IMMEDIATELY;
            if exclusive {
                flags |= LOCKFILE_EXCLUSIVE_LOCK;
            }
            // Synchronous handle, no pending requests or waits on another window.
            if unsafe { LockFileEx(file.as_raw_handle(), flags, 0, 1, 0, &mut position) } == 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
                    return Ok(None);
                }
                return Err(error);
            }
        }
        Ok(Some(file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs, process::Command};

    #[test]
    fn paths_coordinate_across_processes() -> Result<()> {
        const CHILD: &str = "SFTPIER_LOCK_TEST_CHILD";
        let child = env::var_os(CHILD);
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join(".work").join(
            child
                .clone()
                .unwrap_or_else(|| crate::storage::unique_id().into()),
        );
        let locks = || Locks {
            base: &base,
            host: b"host",
            platform: Platform::Windows,
            ranges: BTreeMap::new(),
        };
        if child.is_some() {
            assert!(locks().read_file("/c:/dir/file").try_lock()?.is_none());
            assert!(locks().tree("/C:/Dir").try_lock()?.is_none());
            assert!(locks().tree("/C:/Dir/File/nested").try_lock()?.is_none());
            assert!(locks().tree("/C:/Dir/other").try_lock()?.is_some());
            assert!(locks().read_file("/C:/read").try_lock()?.is_some());
            assert!(locks().tree("/C:/read").try_lock()?.is_none());
            assert!(
                locks()
                    .local_tree(&base.join("LOCAL"))?
                    .try_lock()?
                    .is_none()
            );
            return Ok(());
        }
        fs::create_dir(&base)?;
        let guard = locks()
            .tree(r"C:\Dir\File")
            .read_file("/C:/read")
            .local_tree(&base.join("local"))?
            .lock()?;
        let status = Command::new(env::current_exe()?)
            .args([
                "--exact",
                "remote::locks::tests::paths_coordinate_across_processes",
            ])
            .env(CHILD, base.file_name().unwrap())
            .status()?;
        assert!(status.success());
        drop(guard);
        assert!(locks().tree("/c:/dir").try_lock()?.is_some());
        assert_eq!(base.join("operations.lock").metadata()?.len(), 0);
        fs::remove_dir_all(base)?;
        Ok(())
    }
}
