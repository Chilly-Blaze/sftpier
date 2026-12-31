use crate::remote::{Entry, Remote, Result, failure, join, valid_leaf};
use ssh2::FileStat;
use std::{
    fs::{self, File, FileTimes, OpenOptions},
    io::{self, Read, Write},
    net::{Shutdown, TcpStream},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, UNIX_EPOCH},
};

mod archive;
mod exec;
pub mod peer;
mod upload;

pub(crate) use exec::try_remove_directory;

#[derive(Clone, Default)]
pub struct Stop(Arc<TransferControl>);

#[derive(Default)]
struct TransferControl {
    cancelled: AtomicBool,
    forced: AtomicBool,
    socket: Mutex<Option<TcpStream>>,
}

impl Stop {
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Relaxed)
    }

    pub fn force(&self) {
        self.cancel();
        self.0.forced.store(true, Ordering::Relaxed);
        if let Some(socket) = self.0.socket.lock().unwrap().as_ref() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    fn forced(&self) -> bool {
        self.0.forced.load(Ordering::Relaxed)
    }

    fn bind(&self, remote: &Remote) -> Result<()> {
        let mut socket = self.0.socket.lock().unwrap();
        check_stop(self)?;
        *socket = Some(remote.transfer_socket()?);
        Ok(())
    }

    fn unbind(&self) {
        self.0.socket.lock().unwrap().take();
    }
}

struct Unbind<'a>(&'a Stop);

impl Drop for Unbind<'_> {
    fn drop(&mut self) {
        self.0.unbind();
    }
}

pub enum CollisionChoice {
    Overwrite,
    Rename(String),
    Cancel,
}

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
    pub detail: Option<String>,
    pub cleaning: bool,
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
    stop.bind(remote)?;
    let _unbind = Unbind(stop);
    let result = (|| {
        remote.ensure_connected_if(|| check_stop(stop))?;
        stop.bind(remote)?;
        run_bound(remote, transfer, stop, &mut report)
    })();
    if stop.forced() {
        remote.interrupt();
        if let Err(error) = result {
            return Err(if error.to_string().contains("已取消") {
                error
            } else {
                failure(format!("传输已取消。\n{error}"))
            });
        }
    }
    result
}

fn run_bound(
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
        detail: None,
        cleaning: false,
    };
    report(progress.clone());
    let mut plan = Vec::new();
    let mut ends = Vec::new();
    let _lock;
    let mut replacements = upload::Replacements::default();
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
            let mut locks = remote.locks()?;
            let mut roots = Vec::new();
            let mut names = std::collections::BTreeSet::new();
            for local in paths {
                check_stop(stop)?;
                let leaf = local
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| valid_leaf(s))
                    .ok_or_else(|| failure(format!("无法上传此名称：{}", local.display())))?;
                let (dest, replacement) =
                    upload::destination(remote, &target, leaf, &local, &mut names, stop)?;
                locks.local_tree(&local)?.tree(&dest);
                if let Some(pending) = replacement {
                    locks.tree(&pending.target);
                    replacements.insert(dest.clone(), pending);
                }
                roots.push((local, dest));
            }
            _lock = locks.lock()?;
            for (local, dest) in roots {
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
            let mut locks = remote.locks()?;
            for entry in &entries {
                check_stop(stop)?;
                locks
                    .tree(&join(&source, &entry.name))
                    .local_tree(&local_child(&target, &entry.name)?)?;
            }
            _lock = locks.lock()?;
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
                                perm: Some(
                                    replacements
                                        .get(path)
                                        .and_then(|p| p.before.mode)
                                        .unwrap_or_else(|| mode(meta)),
                                ),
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
        upload::publish(remote, &replacements, stop, &mut created)?;
        Ok(plan.len())
    })();
    if let Err(error) = result {
        let mut left = 0;
        let mut first_left = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        let previous_timeout = remote.session.timeout();
        remote.session.set_timeout(1000);
        if !created.is_empty() {
            progress.cleaning = true;
            progress.item = "正在清理暂存…".into();
            report(progress.clone());
        }
        for entry in created.into_iter().rev() {
            let rollback = match entry {
                Created::Remote(path, _)
                    if stop.forced() || remote.interrupted() || Instant::now() >= deadline =>
                {
                    first_left.get_or_insert(path);
                    left += 1;
                    continue;
                }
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
        remote.session.set_timeout(previous_timeout);
        let error = if left == 0 {
            error
        } else {
            failure(format!(
                "{error}\n有 {left} 个部分传输项目未能清理。{}",
                first_left.map_or_else(String::new, |path| format!("远端路径示例：{path}"))
            ))
        };
        return Err(match progress.detail {
            Some(original) if !error.to_string().contains(&original) && !stop.cancelled() => {
                failure(format!("{error}\n{original}"))
            }
            _ => error,
        });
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
    if !valid_windows_leaf(name) {
        return Err(failure(format!("该远程名称无法在 Windows 中保存：{name}")));
    }
    Ok(parent.join(name))
}

fn valid_windows_leaf(name: &str) -> bool {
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
    valid_leaf(name)
        && !reserved
        && !name.ends_with(['.', ' '])
        && !name
            .chars()
            .any(|c| c < ' ' || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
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
    if stop.cancelled() {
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
    #[ignore = "requires project-local tar fixture with a 14s unpack pause"]
    fn packed_upload_resumes_after_backpressure() -> Result<()> {
        let (base, mut remote, name) = delayed_archive()?;
        let start = Instant::now();
        let mut last = None;
        let count = run(
            &mut remote,
            Transfer::Upload {
                paths: vec![base.join(&name)],
                target: "/".into(),
            },
            &Stop::default(),
            |p| last = Some(p),
        )?;
        assert!(start.elapsed() >= Duration::from_secs(14));
        assert_eq!(count, 33);
        let last = last.unwrap();
        assert_eq!(last.done, count);
        assert!(last.detail.is_none());
        let mut contents = Vec::new();
        remote
            .sftp
            .open(Path::new(&format!("/{name}/00")))?
            .read_to_end(&mut contents)?;
        assert_eq!(contents, vec![0x7a; 4 * 1024 * 1024]);
        remote.delete_tree(&join("/", &name), 0)?;
        fs::remove_dir_all(base)?;
        Ok(())
    }

    #[test]
    #[ignore = "requires stalled tar fixture and SFTPIER_TEST_IDLE_MS=800"]
    fn stalled_archive_times_out_and_can_be_cancelled() -> Result<()> {
        let (base, mut remote, name) = delayed_archive()?;
        for action in ["timeout", "cancel", "force"] {
            let stop = Stop::default();
            let mut armed = false;
            let start = Instant::now();
            let result = std::thread::scope(|scope| {
                run(
                    &mut remote,
                    Transfer::Upload {
                        paths: vec![base.join(&name)],
                        target: "/".into(),
                    },
                    &stop,
                    |p| {
                        if action != "timeout" && !armed && p.item.starts_with("打包传输") {
                            armed = true;
                            let s = stop.clone();
                            scope.spawn(move || {
                                std::thread::sleep(Duration::from_millis(200));
                                if action == "force" {
                                    s.force();
                                } else {
                                    s.cancel();
                                }
                            });
                        }
                    },
                )
            });
            let error = result.unwrap_err().to_string();
            assert!(
                error.contains(if action == "timeout" {
                    "长时间无进展"
                } else {
                    "已取消"
                }),
                "{error}"
            );
            assert!(error.contains(".partial"), "{error}");
            assert!(start.elapsed() < Duration::from_secs(5));
            remote.ensure_connected()?;
            assert!(!remote.exists(&join("/", &name))?);
        }
        fs::remove_dir_all(base)?;
        Ok(())
    }

    fn delayed_archive() -> Result<(PathBuf, Remote, String)> {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".work")
            .join(crate::storage::unique_id());
        let name = format!("backpressure-{}", crate::storage::unique_id());
        let source = base.join(&name);
        fs::create_dir_all(&source)?;
        fs::write(source.join("00"), vec![0x7a; 4 * 1024 * 1024])?;
        for index in 1..32 {
            fs::write(source.join(format!("{index:02}")), [index as u8])?;
        }
        let profile = crate::config::Profile::new(
            "fixture".into(),
            "127.0.0.1".into(),
            std::env::var("SFTPIER_FIXTURE_PORT")?.parse()?,
            "fixture".into(),
            "/".into(),
            zeroize::Zeroizing::new("loopback-fixture".into()),
            None,
        )?;
        let remote = Remote::connect(&profile, &base)?;
        Ok((base, remote, name))
    }

    #[test]
    #[ignore = "requires fixture with --no-cleanup --remove-delay 0.03"]
    fn cancelling_sftp_cleanup_preserves_the_original_error() -> Result<()> {
        let (base, remote, _) = delayed_archive()?;
        let stage = join(
            "/",
            &format!(".sftpier-{}.partial", crate::storage::unique_id()),
        );
        remote.sftp.mkdir(Path::new(&stage), 0o700)?;
        for index in 0..64 {
            remote
                .exclusive(&join(&stage, &index.to_string()), 0o600)?
                .close()?;
        }
        let stop = Stop::default();
        let mut progress = Progress {
            route: None,
            item: String::new(),
            bytes: 0,
            total: 0,
            done: 0,
            count: 64,
            detail: None,
            cleaning: false,
        };
        let cause = failure("远端 tar 退出码 2。");
        let result = std::thread::scope(|scope| {
            archive::clean_remote(
                &remote,
                &stage,
                &stop,
                cause.as_ref(),
                &mut progress,
                &mut |p| {
                    assert!(p.cleaning);
                    scope.spawn(|| {
                        std::thread::sleep(Duration::from_millis(180));
                        stop.cancel();
                    });
                },
            )
        });
        let error = result.unwrap_err().to_string();
        assert!(
            error.contains("退出码 2") && error.contains("已取消") && error.contains(&stage),
            "{error}"
        );
        assert!(!remote.entries(&stage)?.0.is_empty());
        remote.delete_tree(&stage, 0)?;
        fs::remove_dir_all(base)?;
        Ok(())
    }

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
            .join(crate::storage::unique_id());
        let name = format!("test '项目 {}", crate::storage::unique_id());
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
        let second = Remote::connect(&profile, &base).unwrap();
        let writing = second
            .locks()
            .unwrap()
            .tree(&join("/", &name))
            .lock()
            .unwrap();
        let blocked = run(&mut remote, upload(), &stop, |_| {}).unwrap_err();
        assert!(blocked.to_string().contains("其他窗口"));
        assert!(!remote.exists(&join("/", &name)).unwrap());
        drop(writing);
        let cancel = Stop::default();
        let error = run(&mut remote, upload(), &cancel, |p| {
            if p.bytes > 0 {
                cancel.cancel();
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
    fn windows_removal_requires_the_marker_and_uses_literal_paths() -> Result<()> {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        for path in [
            "/",
            "/D:",
            "/D:/",
            "/D:/../folder",
            "/D:/x:stream",
            "/relative",
        ] {
            assert!(exec::windows_remove_command(path, None).is_none(), "{path}");
        }
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR"));
        let base = workspace.join(".work").join(crate::storage::unique_id());
        fs::create_dir_all(&base)?;
        let folder = base.join("项目 [1] O'Neil $test");
        fs::create_dir(&folder)?;
        fs::write(folder.join("child.txt"), b"data")?;
        let sibling = base.join("项目 1 O'Neil $test");
        fs::create_dir(&sibling)?;
        let marker = ".sftpier-test.check";
        let path = crate::remote::windows_path(folder.to_str().unwrap());
        let command = exec::windows_remove_command(&path, Some(marker)).unwrap();
        let run = || {
            let mut args = command.split_ascii_whitespace();
            Command::new(args.next().unwrap())
                .args(args)
                .creation_flags(0x08000000) // CREATE_NO_WINDOW
                .output()
        };
        assert_eq!(run()?.stdout, b"skip");
        assert!(folder.is_dir());
        fs::write(folder.join(marker), b"")?;
        let result = run()?;
        assert!(result.status.success(), "{result:?}");
        assert!(!folder.try_exists()?);
        fs::remove_dir(sibling)?;
        fs::remove_dir(base)?;
        Ok(())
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
