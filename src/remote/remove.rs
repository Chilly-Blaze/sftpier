//! Recursive removal has distinct semantics: never follow links, tolerate
//! vanished children, and verify the shell shares the selected SFTP root.
use super::{
    Notice, Platform, Remote, Result, check_depth,
    command::{quoted, windows_remove_command},
    control::Stop,
    exec::Exec,
    failure, is_missing, join,
    path::drive,
};
use crate::filename::{require_leaf, valid_leaf};
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

enum DeleteTarget {
    Selected,
    File,
    Unknown,
}

enum DeleteStep {
    Checking,
    Removed,
    Server,
}

impl Remote {
    pub(super) fn delete(
        &self,
        directory: &str,
        names: Vec<String>,
    ) -> Result<(String, &'static str)> {
        let mut locks = self.locks()?;
        for name in &names {
            require_leaf(name)?;
            locks.tree(&join(directory, name));
            if self.platform == Platform::Windows && drive(name) {
                return Err(failure("无法删除 Windows 盘符。"));
            }
        }
        let _lock = locks.lock()?;
        let started = Instant::now();
        let mut last = started;
        let mut removed = 0usize;
        let mut progress = |step: DeleteStep| {
            if matches!(step, DeleteStep::Removed) {
                removed += 1;
            }
            let interval = match step {
                DeleteStep::Server => Duration::from_secs(1),
                _ => Duration::from_millis(250),
            };
            if last.elapsed() >= interval {
                let message = match step {
                    DeleteStep::Server => {
                        format!("服务器正在删除… · {} 秒", started.elapsed().as_secs())
                    }
                    DeleteStep::Checking | DeleteStep::Removed => {
                        format!("正在删除… · 已删除 {removed} 项")
                    }
                };
                self.announce(Notice::Deleting(message));
                last = Instant::now();
            }
            Ok(())
        };
        for name in &names {
            let path = join(directory, name);
            self.remove_entry(&path, 0, DeleteTarget::Selected, &mut progress)?;
        }
        let label = if names.len() == 1 {
            names.into_iter().next().unwrap()
        } else {
            format!("{} 个项目", names.len())
        };
        Ok((label, "已删除"))
    }

    #[cfg(test)]
    pub(crate) fn delete_tree(&self, path: &str, depth: u32) -> Result<()> {
        self.delete_tree_checked(path, depth, &mut || Ok(()))
    }

    pub(crate) fn delete_tree_checked(
        &self,
        path: &str,
        depth: u32,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        self.remove_entry(path, depth, DeleteTarget::Unknown, &mut |_| check())
    }

    fn remove_entry(
        &self,
        path: &str,
        depth: u32,
        kind: DeleteTarget,
        progress: &mut dyn FnMut(DeleteStep) -> Result<()>,
    ) -> Result<()> {
        progress(DeleteStep::Checking)?;
        check_depth(depth as usize)?;
        let target = Path::new(path);
        // A file reported by READDIR can be unlinked directly. Always lstat
        // before descending, even if the listing said it was a directory.
        let mut delete = || -> Result<()> {
            if matches!(kind, DeleteTarget::File) || !self.sftp.lstat(target)?.is_dir() {
                self.sftp.unlink(target)?;
                return Ok(());
            }
            if matches!(kind, DeleteTarget::Selected)
                && try_remove_directory(self, path, || {
                    let _ = progress(DeleteStep::Server);
                })?
            {
                return Ok(());
            }
            let (children, skipped) =
                self.entries_checked(path, &mut || progress(DeleteStep::Checking))?;
            if skipped > 0 {
                return Err(failure(format!(
                    "{path}：目录包含 {skipped} 个无法通过 SFTP 删除的文件名。"
                )));
            }
            for entry in children {
                let child = if entry.file() {
                    DeleteTarget::File
                } else {
                    DeleteTarget::Unknown
                };
                self.remove_entry(&join(path, &entry.name), depth + 1, child, progress)?;
            }
            progress(DeleteStep::Checking)?;
            self.sftp.rmdir(target)?;
            if matches!(kind, DeleteTarget::Selected) && self.exists(path)? {
                return Err(failure(format!("删除后远程目录仍存在：{path}")));
            }
            Ok(())
        };
        match delete() {
            // A file may disappear between READDIR and REMOVE (e.g. log rotation).
            Err(e) if e.downcast_ref::<ssh2::Error>().is_some_and(is_missing) => Ok(()),
            Err(e) if e.is::<ssh2::Error>() => Err(failure(format!("{path}：{e}"))),
            Err(e) => Err(e),
            Ok(()) => progress(DeleteStep::Removed),
        }
    }
}

// SFTP and the shell may expose different roots. Require the shell to see
// the exclusive marker inside the directory selected for deletion.
fn try_remove_directory(remote: &Remote, path: &str, mut tick: impl FnMut()) -> Result<bool> {
    if !path.starts_with('/') || !path[1..].split('/').all(valid_leaf) {
        return Ok(false);
    }
    let name = format!(".sftpier-{}.check", crate::storage::unique_id());
    let marker = join(path, &name);
    let (program, command) = match remote.platform {
        Platform::Linux => (
            "rm",
            format!(
                "if test -f {}; then rm -rf -- {} 2>&1; else printf skip; fi",
                quoted(remote.platform, &marker)?,
                quoted(remote.platform, path)?,
            ),
        ),
        Platform::Windows => {
            let Some(command) = windows_remove_command(path, Some(&name)) else {
                return Ok(false);
            };
            ("Remove-Item", command)
        }
    };
    let mut file = match remote.exclusive(&marker, 0o600) {
        Ok(file) => file,
        Err(e)
            if e.downcast_ref::<ssh2::Error>()
                .is_some_and(|e| matches!(e.code(), ssh2::ErrorCode::SFTP(_))) =>
        {
            return Ok(false);
        }
        Err(e) => return Err(e),
    };
    let result = (|| {
        file.close()?;
        let stop = Stop::default();
        let mut channel = match Exec::open(remote, &stop, &command) {
            Ok(channel) => channel,
            Err(e)
                if !remote.interrupted()
                    && e.downcast_ref::<io::Error>()
                        .is_some_and(|e| e.kind() == io::ErrorKind::Other) =>
            {
                return Ok(false);
            }
            Err(e) => return Err(e),
        };
        channel.require_process_exit();
        let mut output = [0; 1024];
        let mut diagnostic = Vec::new();
        loop {
            let n = channel.read_with(&mut output, || {
                tick();
                Ok(())
            })?;
            if n == 0 {
                break;
            }
            let keep = n.min(output.len() - diagnostic.len());
            diagnostic.extend_from_slice(&output[..keep]);
        }
        channel.close(program).map_err(|e| {
            let detail = String::from_utf8_lossy(&diagnostic);
            let detail = detail.trim();
            if detail.is_empty() {
                failure(format!("{e}\n{path}"))
            } else {
                failure(format!("{detail}\n{path}：{e}"))
            }
        })?;
        if diagnostic == b"skip" {
            return Ok(false);
        }
        if remote.exists(path)? {
            return Err(failure(format!("删除后远程目录仍存在：{path}")));
        }
        Ok(true)
    })();
    if !matches!(result, Ok(true)) && !remote.interrupted() {
        let _ = remote.sftp.unlink(Path::new(&marker));
    }
    result
}
