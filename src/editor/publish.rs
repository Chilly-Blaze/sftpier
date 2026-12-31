//! Compare and publish within one operation lock. A conflict never consumes
//! the local copy, and an overwrite approval applies to one observed version.
use super::{Editing, Recovery, Save, Update, watch::Revision};
use crate::{
    file_io::{Hash, copy_hashed},
    remote::{Remote, Result, Stamp, Version, failure, join, parent, require_leaf},
    storage::unique_id,
};
use std::{fs::File, path::Path};

enum Publication {
    Saved(Stamp, Option<Recovery>),
    Conflict(Version),
}

impl Editing {
    pub(super) fn upload(&mut self, remote: &Remote, current: Revision) -> Result<Update> {
        let source = &self.recovery.remote;
        let directory = parent(source, remote.platform);
        let temp = join(directory, &format!(".sftpier-{}.pending", unique_id()));
        let mut locks = remote.locks()?;
        locks.tree(&temp);
        if let Save::As(name) = &self.save {
            require_leaf(name)?;
            locks.read_file(source).tree(&join(directory, name));
        } else {
            locks.tree(source);
        }
        let Some(_lock) = locks.try_lock()? else {
            return Ok(Update::Waiting);
        };

        let stat = remote.inspect(source)?;
        let expected = match &self.save {
            Save::Automatic => Version::File(self.stamp, self.watch.baseline()),
            Save::Overwrite(approved) => *approved,
            Save::As(name) => {
                if remote.exists(&join(directory, name))? {
                    self.save = Save::Automatic;
                    return Err(failure("另存名称已存在，请选择其他名称。"));
                }
                Version::Missing
            }
            Save::Pending(_) => return Ok(Update::Waiting),
        };
        if !matches!(self.save, Save::As(_)) && !expected.matches_metadata(stat.as_ref()) {
            return Ok(self.conflict(remote.version(source, stat.as_ref(), &|| Ok(()))?));
        }

        let mode = stat
            .filter(|s| s.is_file())
            .and_then(|s| s.perm)
            .map(|m| m & 0o777);
        // Only clean up paths we successfully created exclusively.
        let output = remote.exclusive(&temp, 0o600)?;
        let result = self
            .stage(output, current.hash)
            .and_then(|()| self.publish(remote, &temp, expected, mode));
        if !matches!(result, Ok(Publication::Saved(..))) {
            let _ = remote.sftp.unlink(Path::new(&temp));
        }
        match result? {
            Publication::Conflict(observed) => Ok(self.conflict(observed)),
            Publication::Saved(stamp, recovery) => {
                self.stamp = stamp;
                if let Some(recovery) = recovery {
                    self.recovery = recovery;
                    self.save = Save::Automatic;
                    self.recovery.write(&self.folder)?;
                }
                Ok(Update::Saved(self.recovery.name.clone()))
            }
        }
    }

    fn stage(&self, mut output: ssh2::File, expected: Hash) -> Result<()> {
        let mut local = File::open(&self.file)?;
        let hash = copy_hashed(&mut local, &mut output, &|| Ok(()))?;
        output.close()?;
        if hash != expected {
            return Err(failure("文件仍在保存，稍后重试。"));
        }
        Ok(())
    }

    fn publish(
        &self,
        remote: &Remote,
        temp: &str,
        expected: Version,
        mode: Option<u32>,
    ) -> Result<Publication> {
        remote.sftp.setstat(
            Path::new(temp),
            ssh2::FileStat {
                size: None,
                uid: None,
                gid: None,
                perm: mode,
                atime: None,
                mtime: None,
            },
        )?;
        let stamp = Stamp::from(&remote.sftp.lstat(Path::new(temp))?);
        let source = &self.recovery.remote;
        if let Save::As(name) = &self.save {
            let dest = join(parent(source, remote.platform), name);
            remote.publish_new(temp, &dest)?;
            return Ok(Publication::Saved(
                stamp,
                Some(Recovery {
                    remote: dest,
                    name: name.clone(),
                }),
            ));
        }

        // Include the digest to catch equal-length changes within one timestamp tick.
        let observed = remote.version(source, remote.inspect(source)?.as_ref(), &|| Ok(()))?;
        if observed != expected {
            return Ok(Publication::Conflict(observed));
        }
        if observed == Version::Missing {
            remote.publish_new(temp, source)?;
        } else {
            remote.replace(temp, source)?;
        }
        Ok(Publication::Saved(stamp, None))
    }
}
