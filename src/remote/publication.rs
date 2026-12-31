//! The same snapshot and publication primitives protect uploads and online edits.
use super::{Remote, Result, failure, is_missing, join};
use crate::file_io::{Hash, copy_hashed};
use ssh2::{FileStat, Session};
use std::{
    io::{self, Read, Write},
    path::Path,
};

/// Replacements are always staged in the same directory as the destination.
pub(crate) fn pending_path(directory: &str) -> String {
    join(
        directory,
        &format!(".sftpier-{}.pending", crate::storage::unique_id()),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    mtime: Option<u64>,
    size: Option<u64>,
}

impl From<&ssh2::FileStat> for Stamp {
    fn from(stat: &ssh2::FileStat) -> Self {
        Self {
            mtime: stat.mtime,
            size: stat.size,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Version {
    File(Stamp, Hash),
    Missing,
    Other,
}

impl Version {
    pub(crate) fn matches_metadata(self, stat: Option<&FileStat>) -> bool {
        match (self, stat) {
            (Self::File(stamp, _), Some(s)) => s.is_file() && stamp == s.into(),
            (Self::Missing, None) => true,
            _ => false,
        }
    }
}

impl Remote {
    /// Restore only permissions and timestamps. Passing a source FileStat to
    /// SETSTAT unchanged could truncate a new file or change its ownership.
    pub(crate) fn set_attributes(
        &self,
        path: &Path,
        mode: Option<u32>,
        atime: Option<u64>,
        mtime: Option<u64>,
    ) -> Result<()> {
        self.sftp.setstat(
            path,
            FileStat {
                size: None,
                uid: None,
                gid: None,
                perm: mode.map(|m| m & 0o777),
                atime,
                mtime,
            },
        )?;
        Ok(())
    }

    pub(crate) fn inspect(&self, path: &str) -> Result<Option<FileStat>> {
        match self.sftp.lstat(Path::new(path)) {
            Ok(stat) => Ok(Some(stat)),
            Err(e) if is_missing(&e) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) fn exists(&self, path: &str) -> Result<bool> {
        Ok(self.inspect(path)?.is_some())
    }

    pub(crate) fn version(
        &self,
        path: &str,
        stat: Option<&FileStat>,
        check: &dyn Fn() -> io::Result<()>,
    ) -> Result<Version> {
        match stat {
            None => Ok(Version::Missing),
            Some(s) if s.is_file() => {
                let mut file = self.sftp.open(Path::new(path))?;
                let hash = copy_hashed(&mut file, &mut io::sink(), check)?;
                Ok(Version::File(s.into(), hash))
            }
            Some(_) => Ok(Version::Other),
        }
    }

    pub(crate) fn publish_new(&self, temp: &str, target: &str) -> Result<()> {
        self.sftp.rename(
            Path::new(temp),
            Path::new(target),
            Some(ssh2::RenameFlags::empty()),
        )?;
        Ok(())
    }

    pub(crate) fn replace(&self, temp: &str, target: &str) -> Result<()> {
        atomic_replace(&self.session, temp, target)
    }
}

// Libssh2's Rust wrapper lacks the OpenSSH atomic rename API. Use a separate SFTP
// subsystem channel so the ordinary SFTP handle never sees these packets.
fn atomic_replace(session: &Session, from: &str, to: &str) -> Result<()> {
    let mut channel = session.channel_session()?;
    channel.subsystem("sftp")?;
    packet(&mut channel, &[1, 0, 0, 0, 3])?;
    if receive(&mut channel)?.first() != Some(&2) {
        return Err(failure("SFTP 原子替换通道初始化失败。"));
    }
    let mut request = vec![200, 0, 0, 0, 1];
    for value in ["posix-rename@openssh.com", from, to] {
        request.extend_from_slice(&(value.len() as u32).to_be_bytes());
        request.extend_from_slice(value.as_bytes());
    }
    packet(&mut channel, &request)?;
    let reply = receive(&mut channel)?;
    if !reply.starts_with(&[101, 0, 0, 0, 1]) || reply.len() < 9 {
        return Err(failure("服务器返回了无效的 SFTP 替换响应。"));
    }
    let status = u32::from_be_bytes(reply[5..9].try_into().unwrap());
    if status == 0 {
        Ok(())
    } else {
        Err(failure(format!("服务器拒绝原子替换（SFTP {status}）。")))
    }
}

fn packet(out: &mut impl Write, payload: &[u8]) -> io::Result<()> {
    out.write_all(&(payload.len() as u32).to_be_bytes())?;
    out.write_all(payload)?;
    out.flush()
}

fn receive(input: &mut impl Read) -> Result<Vec<u8>> {
    let mut n = [0; 4];
    input.read_exact(&mut n)?;
    let n = u32::from_be_bytes(n) as usize;
    if !(1..=64 * 1024).contains(&n) {
        return Err(failure("SFTP 响应长度无效。"));
    }
    let mut payload = vec![0; n];
    input.read_exact(&mut payload)?;
    Ok(payload)
}
