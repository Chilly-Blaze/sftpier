//! Bounded rollback. Only remove paths created exclusively by this transfer.
//! Preserve the original failure even if a remote cleanup also fails.
use super::{Reporter, Stop, plan::Item};
use crate::remote::{command, exec::Exec};
use crate::{
    config::Platform,
    file_io::remove_local_file,
    remote::{Remote, Result, failure, join},
};
use std::{
    error::Error,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

type Cause = Box<dyn Error + Send + Sync>;

enum Created {
    Remote(String, bool),
    Local(PathBuf, bool),
}

#[derive(Default)]
pub(super) struct Journal(Vec<Created>);

impl Journal {
    pub(super) fn record(&mut self, item: &Item) {
        self.0.push(match item {
            Item::Upload { remote, .. } => Created::Remote(remote.clone(), item.dir()),
            Item::Download { local, .. } => Created::Local(local.clone(), item.dir()),
        });
    }

    pub(super) fn published(&mut self, stage: &str) {
        self.0
            .retain(|entry| !matches!(entry, Created::Remote(path, _) if path == stage));
    }

    pub(super) fn rollback(
        self,
        remote: &Remote,
        stop: &Stop,
        progress: &mut Reporter,
        error: Cause,
    ) -> Cause {
        let was_cancelled = stop.cancelled();
        let mut left = 0;
        let mut first_left = None;
        if !self.0.is_empty() {
            progress.cleaning(error.as_ref());
        }
        let budget = Budget::new(remote, stop, was_cancelled);
        for entry in self.0.into_iter().rev() {
            let removed = match entry {
                Created::Remote(path, dir) => {
                    let result = budget.check().and_then(|()| {
                        let path = Path::new(&path);
                        if dir {
                            remote.sftp.rmdir(path)?;
                        } else {
                            remote.sftp.unlink(path)?;
                        }
                        Ok(())
                    });
                    if result.is_err() {
                        first_left.get_or_insert(path);
                    }
                    result.is_ok()
                }
                Created::Local(path, true) => fs::remove_dir(path).is_ok(),
                Created::Local(path, false) => remove_local_file(&path).is_ok(),
            };
            if !removed {
                left += 1;
            }
        }
        let error = if left == 0 {
            error
        } else {
            super::failure::leftovers(format!(
                "{error}\n有 {left} 个部分传输项目未能清理。{}",
                first_left.map_or_else(String::new, |path| format!("远端路径示例：{path}"))
            ))
        };
        match &progress.state.detail {
            Some(original) if !error.to_string().contains(original) && !stop.cancelled() => {
                failure(format!("{error}\n{original}"))
            }
            _ => error,
        }
    }
}

/// Cancellation that caused rollback still permits cleanup. A new cancellation
/// during cleanup, a forced stop or an expired deadline ends remote I/O.
struct Budget<'a> {
    remote: &'a Remote,
    stop: &'a Stop,
    cancelled: bool,
    previous: u32,
    deadline: Instant,
}

impl<'a> Budget<'a> {
    fn new(remote: &'a Remote, stop: &'a Stop, cancelled: bool) -> Self {
        let previous = remote.session.timeout();
        remote.session.set_timeout(1000);
        Self {
            remote,
            stop,
            cancelled,
            previous,
            deadline: Instant::now() + Duration::from_secs(5),
        }
    }

    fn check(&self) -> Result<()> {
        if self.remote.interrupted()
            || self.stop.forced()
            || (!self.cancelled && self.stop.cancelled())
        {
            return Err(failure("暂存清理已取消。"));
        }
        if Instant::now() >= self.deadline {
            return Err(failure("SFTP 暂存清理超时。"));
        }
        Ok(())
    }
}

impl Drop for Budget<'_> {
    fn drop(&mut self) {
        self.remote.session.set_timeout(self.previous);
    }
}

pub(super) fn stage_name() -> String {
    format!(".sftpier-{}.partial", crate::storage::unique_id())
}

/// Only a directory we created and locked can be recursively rolled back.
/// A remote process may still be writing, so Drop must never perform I/O.
#[must_use]
pub(super) struct RemoteStage<'a> {
    remote: &'a Remote,
    path: String,
    _lock: File,
}

impl<'a> RemoteStage<'a> {
    pub(super) fn create(remote: &'a Remote, parent: &str) -> Result<Self> {
        let path = join(parent, &stage_name());
        let lock = remote.locks()?.tree(&path).lock()?;
        remote.sftp.mkdir(Path::new(&path), 0o700)?;
        Ok(Self {
            remote,
            path,
            _lock: lock,
        })
    }

    pub(super) fn path(&self) -> &str {
        &self.path
    }

    /// All roots have been published. Failure to remove an empty directory
    /// must not trigger another transfer or rollback of a published root.
    pub(super) fn finish(self) {
        let _ = self.remote.sftp.rmdir(Path::new(&self.path));
    }

    pub(super) fn abandon(self, cause: &dyn Error, reason: &str) -> Cause {
        leftover(cause, &self.path, reason)
    }

    pub(super) fn rollback(
        self,
        stop: &Stop,
        cause: &dyn Error,
        progress: &mut Reporter,
    ) -> Result<()> {
        let remote = self.remote;
        let stage = self.path();
        if stop.forced() || remote.interrupted() {
            return Err(leftover(cause, stage, "连接已中断，无法确认远端清理结果"));
        }
        let was_cancelled = stop.cancelled();
        progress.cleaning(cause);
        if stage.rsplit('/').next().is_some_and(is_stage_name) {
            match cleanup_command(remote, stage, stop) {
                Ok(()) => return Ok(()),
                Err(e)
                    if remote.interrupted()
                        || stop.forced()
                        || (!was_cancelled && stop.cancelled()) =>
                {
                    return Err(leftover(cause, stage, &e.to_string()));
                }
                Err(_) => {}
            }
        }
        let budget = Budget::new(remote, stop, was_cancelled);
        let result = remote.delete_tree_checked(stage, 0, &mut || budget.check());
        if result.is_err() && (stop.forced() || Instant::now() >= budget.deadline) {
            remote.interrupt();
        }
        result.map_err(|e| leftover(cause, stage, &e.to_string()))
    }
}

fn cleanup_command(remote: &Remote, stage: &str, stop: &Stop) -> Result<()> {
    let (program, command) = match remote.platform {
        Platform::Linux => (
            "rm",
            format!("rm -rf -- {}", command::quoted(remote.platform, stage)?),
        ),
        Platform::Windows => (
            "Remove-Item",
            command::windows_remove_command(stage, None)
                .ok_or_else(|| failure("路径需要 SFTP 清理。"))?,
        ),
    };
    let mut channel = Exec::open_cleanup(remote, stop, &command)?;
    let mut output = [0; 512];
    while channel.read(&mut output)? != 0 {}
    channel.close(program)
}

fn is_stage_name(name: &str) -> bool {
    name.strip_prefix(".sftpier-")
        .and_then(|id| id.strip_suffix(".partial"))
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
}

fn leftover(cause: &dyn Error, stage: &str, why: &str) -> Cause {
    super::failure::leftovers(format!("{cause}\n{why}。远端暂存可能保留：\n{stage}"))
}
