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

mod archive;
pub mod peer;

pub type Stop = Arc<AtomicBool>;

pub enum Transfer {
    Send {
        pipe: File,
        source: String,
        names: Vec<String>,
    },
    Receive {
        pipe: File,
        target: String,
    },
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
    pub route: Option<&'static str>,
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
    remote: &mut Remote,
    transfer: Transfer,
    stop: &Stop,
    mut report: impl FnMut(Progress),
) -> Result<usize> {
    let mut progress = Progress {
        route: None,
        item: "正在扫描文件和目录…".into(),
        bytes: 0,
        total: 0,
        done: 0,
        count: 0,
    };
    report(progress.clone());
    let mut plan = Vec::new();
    let mut ends = Vec::new();
    match transfer {
        Transfer::Send {
            pipe,
            source,
            names,
        } => {
            return peer::send(remote, pipe, source, names, stop, progress, &mut report);
        }
        Transfer::Receive { pipe, target } => {
            return peer::receive(remote, pipe, target, stop, progress, &mut report);
        }
        Transfer::Upload { paths, target } => {
            for local in paths {
                let leaf = local
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| valid_leaf(s))
                    .ok_or_else(|| failure(format!("无法上传此名称：{}", local.display())))?;
                let dest = join(&target, leaf);
                plan_upload(local, dest, &mut plan, stop, 0)?;
                ends.push(plan.len());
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
                    None,
                )?;
                ends.push(plan.len());
            }
        }
    }
    progress.total = plan.iter().map(Item::size).fold(0, u64::saturating_add);
    progress.count = plan.len();
    let mut created = Vec::new();
    let result = (|| {
        let mut last = Instant::now() - Duration::from_secs(1);
        let mut start = 0;
        for end in ends {
            let group = &plan[start..end];
            start = end;
            check_stop(stop)?;
            if archive::try_stream(remote, group, stop, &mut progress, &mut report)? {
                for item in group {
                    created.push(match item {
                        Item::Upload { remote, .. } => Created::Remote(remote.clone(), item.dir()),
                        Item::Download { local, .. } => Created::Local(local.clone(), item.dir()),
                    });
                }
                continue;
            }
            for item in group {
                check_stop(stop)?;
                progress.item = item.name();
                if progress.done == 0 {
                    report(progress.clone());
                }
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
                if last.elapsed() >= Duration::from_millis(50) {
                    report(progress.clone());
                    last = Instant::now();
                }
            }
            check_stop(stop)?;
            // Children can change directory timestamps. Apply attributes after all children are complete.
            for item in group.iter().rev() {
                check_stop(stop)?;
                match item {
                    Item::Upload {
                        remote: path, meta, ..
                    } => {
                        remote.sftp.setstat(
                            Path::new(path),
                            FileStat {
                                size: None,
                                uid: None,
                                gid: None,
                                perm: Some(mode(meta)),
                                atime: timestamp(meta.accessed()),
                                mtime: timestamp(meta.modified()),
                            },
                        )?;
                    }
                    Item::Download { local, stat, .. } => set_windows_attributes(local, stat)?,
                }
            }
        }
        check_stop(stop)?;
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

fn timestamp(time: io::Result<std::time::SystemTime>) -> Option<u64> {
    time.ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

fn mode(meta: &fs::Metadata) -> u32 {
    if meta.is_dir() {
        0o755
    } else if meta.permissions().readonly() {
        0o444
    } else {
        0o644
    }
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
    listed: Option<FileStat>,
) -> Result<()> {
    check_depth(stop, depth)?;
    if local.try_exists()? {
        return Err(failure(format!("本地名称已存在：{}", local.display())));
    }
    // READDIR usually includes type, size and times. Avoid one extra RTT per file.
    let stat = match listed {
        Some(stat) if stat.perm.is_some() && stat.size.is_some() && stat.mtime.is_some() => stat,
        _ => remote.sftp.lstat(Path::new(&source))?,
    };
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
                Some(entry.stat),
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
    progress: &mut (impl FnMut(u64) + ?Sized),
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
    #[ignore = "requires project-local loopback SFTP fixture"]
    fn large_directory_streaming_or_sftp_fallback() {
        let port = std::env::var("SFTPIER_FIXTURE_PORT")
            .unwrap()
            .parse()
            .unwrap();
        let fast = std::env::var("SFTPIER_FIXTURE_TAR").as_deref() == Ok("ok");
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".work")
            .join(crate::editor::unique_id());
        let name = format!("test '项目 {}", crate::editor::unique_id());
        let source = base.join(&name);
        let dest = base.join("download");
        fs::create_dir_all(source.join("nested")).unwrap();
        fs::create_dir_all(source.join("empty")).unwrap();
        fs::create_dir(&dest).unwrap();
        for i in 0..40 {
            fs::write(
                source.join(format!("nested/{i}.txt")),
                vec![i as u8; i * 511],
            )
            .unwrap();
        }
        let profile = crate::config::Profile::new(
            "test".into(),
            "127.0.0.1".into(),
            port,
            "fixture".into(),
            "/".into(),
            zeroize::Zeroizing::new("loopback-fixture".into()),
            None,
        )
        .unwrap();
        let mut remote = Remote::connect(&profile, &base).unwrap();
        let stop = Stop::default();
        let mut last = None;
        let upload = || Transfer::Upload {
            paths: vec![source.clone()],
            target: "/".into(),
        };
        let cancel = Stop::default();
        let error = run(&mut remote, upload(), &cancel, |p| {
            if p.bytes > 0 {
                cancel.store(true, Ordering::Relaxed);
            }
        })
        .unwrap_err();
        assert!(error.to_string().contains("取消"), "{error}");
        assert!(!remote.exists(&join("/", &name)).unwrap());
        assert_eq!(
            run(&mut remote, upload(), &stop, |p| last = Some(p)).unwrap(),
            43
        );
        assert_eq!(last.as_ref().unwrap().item.starts_with("打包传输"), fast);
        assert!(run(&mut remote, upload(), &stop, |_| {}).is_err());
        let entries = remote
            .entries("/")
            .unwrap()
            .0
            .into_iter()
            .filter(|e| e.name == name)
            .collect();
        let download = Transfer::Download {
            entries,
            source: "/".into(),
            target: dest.clone(),
        };
        assert_eq!(
            run(&mut remote, download, &stop, |p| last = Some(p)).unwrap(),
            43
        );
        let last = last.unwrap();
        assert_eq!(last.item.starts_with("打包传输"), fast);
        assert_eq!(last.bytes, 780 * 511);
        assert!(dest.join(&name).join("empty").is_dir());
        for i in 0..40 {
            assert_eq!(
                fs::read(dest.join(&name).join(format!("nested/{i}.txt"))).unwrap(),
                vec![i as u8; i * 511]
            );
        }
        remote.delete_tree(&join("/", &name), 0).unwrap();
        fs::remove_dir_all(base).unwrap();
    }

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
