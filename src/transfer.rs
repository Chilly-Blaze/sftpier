use crate::remote::{Entry, Remote, Result, failure, join, valid_leaf};
use ssh2::FileStat;
use std::{
    fs::{self, File, FileTimes, OpenOptions},
    io::{self, Read, Write},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, UNIX_EPOCH},
};

pub type Stop = Arc<AtomicBool>;

pub enum Transfer {
    Upload {
        paths: Vec<PathBuf>,
        target: String,
    },
    Download {
        entries: Vec<Entry>,
        source: String,
        target: PathBuf,
    },
}

#[derive(Clone)]
pub struct Progress {
    pub item: String,
    pub bytes: u64,
    pub total: u64,
    pub done: usize,
    pub count: usize,
}

enum Item {
    Upload {
        local: PathBuf,
        remote: String,
        meta: fs::Metadata,
    },
    Download {
        remote: String,
        local: PathBuf,
        stat: FileStat,
    },
}

impl Item {
    fn dir(&self) -> bool {
        match self {
            Self::Upload { meta, .. } => meta.is_dir(),
            Self::Download { stat, .. } => stat.is_dir(),
        }
    }

    fn size(&self) -> u64 {
        if self.dir() {
            return 0;
        }
        match self {
            Self::Upload { meta, .. } => meta.len(),
            Self::Download { stat, .. } => stat.size.unwrap_or(0),
        }
    }

    fn name(&self) -> String {
        let path = match self {
            Self::Upload { local, .. } | Self::Download { local, .. } => local,
        };
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}

enum Created {
    Remote(String, bool),
    Local(PathBuf, bool),
}

pub fn run(
    remote: &Remote,
    transfer: Transfer,
    stop: &Stop,
    mut report: impl FnMut(Progress),
) -> Result<usize> {
    let mut progress = Progress {
        item: "正在扫描文件和目录…".into(),
        bytes: 0,
        total: 0,
        done: 0,
        count: 0,
    };
    report(progress.clone());
    let mut plan = Vec::new();
    match transfer {
        Transfer::Upload { paths, target } => {
            for local in paths {
                let leaf = local
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| valid_leaf(s))
                    .ok_or_else(|| failure(format!("无法上传此名称：{}", local.display())))?;
                let dest = join(&target, leaf);
                plan_upload(local, dest, &mut plan, stop, 0)?;
            }
        }
        Transfer::Download {
            entries,
            source,
            target,
        } => {
            if !target.is_dir() {
                return Err(failure("请选择现有本地目录。"));
            }
            for entry in entries {
                plan_download(
                    remote,
                    join(&source, &entry.name),
                    local_child(&target, &entry.name)?,
                    &mut plan,
                    stop,
                    0,
                )?;
            }
        }
    }
    progress.total = plan.iter().map(Item::size).fold(0, u64::saturating_add);
    progress.count = plan.len();
    let mut created = Vec::new();
    let result = (|| {
        let mut last = Instant::now() - Duration::from_secs(1);
        for item in &plan {
            check_stop(stop)?;
            progress.item = item.name();
            report(progress.clone());
            check_stop(stop)?;
            match item {
                Item::Upload {
                    local,
                    remote: path,
                    meta,
                } => {
                    if meta.is_dir() {
                        remote.sftp.mkdir(Path::new(path), 0o700)?;
                        created.push(Created::Remote(path.clone(), true));
                    } else {
                        let mut input = File::open(local)?;
                        let mut output = remote.exclusive(path, 0o600)?;
                        created.push(Created::Remote(path.clone(), false));
                        stream(&mut input, &mut output, stop, &mut |bytes| {
                            update(bytes, &mut progress, &mut last, &mut report);
                        })?;
                        output.close()?;
                    }
                }
                Item::Download {
                    remote: path,
                    local,
                    stat,
                } => {
                    if stat.is_dir() {
                        fs::create_dir(local)?;
                        created.push(Created::Local(local.clone(), true));
                    } else {
                        let mut input = remote.sftp.open(Path::new(path))?;
                        let mut output = OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .open(local)?;
                        created.push(Created::Local(local.clone(), false));
                        stream(&mut input, &mut output, stop, &mut |bytes| {
                            update(bytes, &mut progress, &mut last, &mut report);
                        })?;
                        output.sync_all()?;
                    }
                }
            }
            progress.done += 1;
            report(progress.clone());
        }
        check_stop(stop)?;
        // Children can change directory timestamps. Apply attributes after all children are complete.
        for item in plan.iter().rev() {
            match item {
                Item::Upload {
                    remote: path, meta, ..
                } => {
                    let timestamp = |time: io::Result<_>| {
                        time.ok()
                            .and_then(|t: std::time::SystemTime| t.duration_since(UNIX_EPOCH).ok())
                            .map(|d| d.as_secs())
                    };
                    let perm = if meta.is_dir() {
                        0o755
                    } else if meta.permissions().readonly() {
                        0o444
                    } else {
                        0o644
                    };
                    remote.sftp.setstat(
                        Path::new(path),
                        FileStat {
                            size: None,
                            uid: None,
                            gid: None,
                            perm: Some(perm),
                            atime: timestamp(meta.accessed()),
                            mtime: timestamp(meta.modified()),
                        },
                    )?;
                }
                Item::Download { local, stat, .. } => set_windows_attributes(local, stat)?,
            }
        }
        Ok(plan.len())
    })();
    if let Err(error) = result {
        let mut left = 0;
        for entry in created.into_iter().rev() {
            let rollback = match entry {
                Created::Remote(path, dir) => if dir {
                    remote.sftp.rmdir(Path::new(&path))
                } else {
                    remote.sftp.unlink(Path::new(&path))
                }
                .map_err(io::Error::other),
                Created::Local(path, true) => fs::remove_dir(path),
                Created::Local(path, false) => remove_local_file(&path),
            };
            if rollback.is_err() {
                left += 1;
            }
        }
        return if left == 0 {
            Err(error)
        } else {
            Err(failure(format!(
                "{error} · 有 {left} 个部分传输项目未能清理。"
            )))
        };
    }
    report(progress);
    result
}

fn update(n: u64, progress: &mut Progress, last: &mut Instant, report: &mut impl FnMut(Progress)) {
    progress.bytes = progress.bytes.saturating_add(n);
    if last.elapsed() >= Duration::from_millis(50) {
        report(progress.clone());
        *last = Instant::now();
    }
}

fn plan_upload(
    local: PathBuf,
    dest: String,
    plan: &mut Vec<Item>,
    stop: &Stop,
    depth: usize,
) -> Result<()> {
    check_depth(stop, depth)?;
    let meta = fs::symlink_metadata(&local)?;
    if meta.file_attributes() & 0x400 != 0 || !(meta.is_dir() || meta.is_file()) {
        return Err(failure(format!(
            "无法上传链接、重解析点或特殊文件：{}",
            local.display()
        )));
    }
    let dir = meta.is_dir();
    plan.push(Item::Upload {
        local: local.clone(),
        remote: dest.clone(),
        meta,
    });
    if dir {
        for child in fs::read_dir(&local)? {
            let child = child?;
            let name = child.file_name();
            let name = name
                .to_str()
                .filter(|s| valid_leaf(s))
                .ok_or_else(|| failure("本地名称无法上传。"))?;
            plan_upload(child.path(), join(&dest, name), plan, stop, depth + 1)?;
        }
    }
    Ok(())
}

fn plan_download(
    remote: &Remote,
    source: String,
    local: PathBuf,
    plan: &mut Vec<Item>,
    stop: &Stop,
    depth: usize,
) -> Result<()> {
    check_depth(stop, depth)?;
    if local.try_exists()? {
        return Err(failure(format!("本地名称已存在：{}", local.display())));
    }
    let stat = remote.sftp.lstat(Path::new(&source))?;
    if !(stat.is_dir() || stat.is_file()) {
        return Err(failure(format!("无法下载链接或特殊文件：{source}")));
    }
    let is_dir = stat.is_dir();
    plan.push(Item::Download {
        remote: source.clone(),
        local: local.clone(),
        stat,
    });
    if is_dir {
        let (entries, skipped) = remote.entries(&source)?;
        if skipped > 0 {
            return Err(failure("目录包含无法下载的文件名。"));
        }
        for entry in entries {
            plan_download(
                remote,
                join(&source, &entry.name),
                local_child(&local, &entry.name)?,
                plan,
                stop,
                depth + 1,
            )?;
        }
    }
    Ok(())
}

pub fn local_child(parent: &Path, name: &str) -> Result<PathBuf> {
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
    if !valid_leaf(name)
        || reserved
        || name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|c| c < ' ' || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    {
        return Err(failure(format!("该远程名称无法在 Windows 中保存：{name}")));
    }
    Ok(parent.join(name))
}

fn set_windows_attributes(path: &Path, stat: &FileStat) -> Result<()> {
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
fn remove_local_file(path: &Path) -> io::Result<()> {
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

fn check_depth(stop: &Stop, depth: usize) -> Result<()> {
    check_stop(stop)?;
    if depth > 256 {
        return Err(failure("目录嵌套超过 256 层。"));
    }
    Ok(())
}

pub fn check_stop(stop: &Stop) -> Result<()> {
    if stop.load(Ordering::Relaxed) {
        return Err(failure("传输已取消。"));
    }
    Ok(())
}

pub fn stream(
    input: &mut impl Read,
    output: &mut impl Write,
    stop: &Stop,
    progress: &mut impl FnMut(u64),
) -> Result<()> {
    let mut buffer = vec![0u8; 128 * 1024];
    loop {
        check_stop(stop)?;
        let n = input.read(&mut buffer)?;
        if n == 0 {
            return Ok(());
        }
        output.write_all(&buffer[..n])?;
        progress(n as u64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_names_cannot_escape_download_target() {
        for name in [
            "..",
            "x/y",
            "x\\y",
            "file:stream",
            "NUL.txt",
            "com¹.txt",
            "trailing.",
        ] {
            assert!(local_child(Path::new("place"), name).is_err(), "{name}");
        }
        assert_eq!(
            local_child(Path::new("place"), "项目.txt").unwrap(),
            Path::new("place").join("项目.txt")
        );
    }
}
