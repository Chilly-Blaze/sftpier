//! A local working copy is retained until the editor closes and all changes
//! have either been published or explicitly resolved by the user.
mod publish;
mod shell;
#[cfg(test)]
mod tests;
mod watch;
#[cfg(not(feature = "verify-ui"))]
use shell::launch;
#[cfg(feature = "verify-ui")]
mod verify;
#[cfg(feature = "verify-ui")]
use verify::launch;

use crate::{
    file_io::copy_hashed,
    filename::{local_child, require_windows_leaf},
    remote::{Remote, Result, Stamp, Version, failure},
    storage::{atomic_json, unique_id},
};
use serde::Serialize;
use shell::EditorProcess;
pub(crate) use shell::supported;
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use watch::{Observation, Revision, Watch};

#[derive(Clone, Serialize)]
struct Recovery {
    remote: String,
    #[serde(skip)]
    name: String,
}

impl Recovery {
    fn write(&self, folder: &Path) -> io::Result<()> {
        atomic_json(&folder.join("recovery.json"), self)
    }
}

enum Save {
    Automatic,
    Pending(Version),
    Overwrite(Version),
    As(String),
}

pub struct Editing {
    stamp: Stamp,
    save: Save,
    recovery: Recovery,
    folder: PathBuf,
    file: PathBuf,
    watch: Watch,
    retry_at: Instant,
    last_error: String,
}

/// Only observable transitions cross the worker channel. A poll without
/// changes, including a busy writer lock, produces no update.
pub enum Update {
    Kept(String),
    Saved(String),
    Conflict(String, bool),
    Failed(String),
    Finished(String),
}

impl Editing {
    pub fn start(remote: &Remote, base: &Path, path: String, name: String) -> Result<Self> {
        Self::open_with(remote, base, path, name, launch)
    }

    fn open_with(
        remote: &Remote,
        base: &Path,
        path: String,
        name: String,
        opener: impl FnOnce(&Path, &str) -> Result<EditorProcess>,
    ) -> Result<Self> {
        let snapshot = remote.locks()?.read_file(&path).lock()?;
        let stat = remote.sftp.lstat(Path::new(&path))?;
        if !stat.is_file() {
            return Err(failure("只能打开普通文件。"));
        }
        let base = base.join("edits");
        fs::create_dir_all(&base)?;
        let folder = base.join(unique_id());
        fs::create_dir(&folder)?;
        let result = (|| {
            let marker = format!("SftPier-{}", unique_id());
            let file = working_file(&folder, &name, &marker)?;
            let last = download(remote, &path, &file)?;
            drop(snapshot);
            let recovery = Recovery { remote: path, name };
            recovery.write(&folder)?;
            let process = opener(&file, &recovery.name)?;
            Ok(Self {
                stamp: Stamp::from(&stat),
                save: Save::Automatic,
                recovery,
                folder: folder.clone(),
                file,
                watch: Watch::new(process, marker, last),
                retry_at: Instant::now(),
                last_error: String::new(),
            })
        })();
        result.inspect_err(|_| {
            let _ = fs::remove_dir_all(folder);
        })
    }

    pub fn keep(self) -> Update {
        Update::Kept(self.file.display().to_string())
    }

    pub fn finish(&mut self) {
        self.watch.finish = true;
    }

    pub fn resolve(&mut self, new_name: Option<String>) {
        if let Save::Pending(version) = self.save {
            self.save = match new_name {
                Some(name) => Save::As(name),
                None => Save::Overwrite(version),
            };
        }
    }

    fn conflict(&mut self, observed: Version) -> Update {
        self.save = Save::Pending(observed);
        Update::Conflict(self.recovery.name.clone(), observed != Version::Other)
    }

    pub fn poll(&mut self, remote: &mut Remote) -> Option<Update> {
        match self.step(remote) {
            Ok(update) => update,
            Err(e) => {
                self.retry_at = Instant::now() + Duration::from_secs(2);
                let message = format!("{} · 本地副本：{}", e, self.file.display());
                if self.last_error == message {
                    return None;
                }
                self.last_error.clone_from(&message);
                Some(Update::Failed(message))
            }
        }
    }

    fn step(&mut self, remote: &mut Remote) -> Result<Option<Update>> {
        let now = Instant::now();
        if now < self.retry_at || matches!(self.save, Save::Pending(_)) {
            return Ok(None);
        }

        match self.watch.observe(&self.file)? {
            Observation::Waiting => Ok(None),
            Observation::Changed(revision) => {
                remote.ensure_connected()?;
                let outcome = self.upload(remote, revision)?;
                if matches!(outcome, Some(Update::Saved(_))) {
                    self.save = Save::Automatic;
                    self.watch.accept(revision);
                    self.last_error.clear();
                }
                Ok(outcome)
            }
            Observation::Unchanged => {
                self.save = Save::Automatic;
                Ok(None)
            }
            Observation::Closed => {
                self.clean()?;
                Ok(Some(Update::Finished(self.recovery.name.clone())))
            }
        }
    }

    fn clean(&self) -> io::Result<()> {
        fs::remove_dir_all(&self.folder)
    }
}

fn working_file(folder: &Path, name: &str, marker: &str) -> Result<PathBuf> {
    let contents = folder.join("file");
    fs::create_dir(&contents)?;
    require_windows_leaf(name)?;
    let original = Path::new(name);
    let stem = original
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("document");
    let stem: String = stem.chars().take(60).collect();
    // Preserve unknown suffixes and extensionless names for Windows Open With.
    let local_name = match original.extension().and_then(|s| s.to_str()) {
        Some(ext) => format!("{stem} [{marker}].{ext}"),
        None => format!("[{marker}] {name}"),
    };
    Ok(local_child(&contents, &local_name)?)
}

fn download(remote: &Remote, path: &str, file: &Path) -> Result<Revision> {
    let mut input = remote.sftp.open(Path::new(path))?;
    let mut output = File::create_new(file)?;
    let hash = copy_hashed(&mut input, &mut output, &|| Ok(()))?;
    output.sync_all()?;
    drop(output);
    // Windows may finalize the modification time when the last writer closes.
    Ok(Revision::from_file(&File::open(file)?, hash)?)
}
