#![allow(unsafe_op_in_unsafe_fn)]

use crate::{
    remote::{Remote, Result, failure, join, parent},
    transfer::{Stop, local_child, stream},
    win::wide,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use ssh2::Session;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::{
    Foundation::*,
    System::Threading::WaitForSingleObject,
    UI::{Shell::*, WindowsAndMessaging::*},
};

type Hash = [u8; 32];
const SETTLE: Duration = Duration::from_millis(650);
const STARTUP: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, PartialEq, Eq)]
struct Revision {
    modified: SystemTime,
    len: u64,
    hash: Hash,
}

#[derive(Clone, Serialize)]
struct Recovery {
    remote: String,
    #[serde(skip)]
    name: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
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
enum Version {
    File(Stamp, Hash),
    Missing,
    Other,
}

pub(crate) fn inspect(remote: &Remote, path: &str) -> Result<Option<ssh2::FileStat>> {
    match remote.sftp.lstat(Path::new(path)) {
        Ok(stat) => Ok(Some(stat)),
        Err(e) if matches!(e.code(), ssh2::ErrorCode::SFTP(2 | 10)) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn version(remote: &Remote, path: &str, stat: Option<&ssh2::FileStat>) -> Result<Version> {
    match stat {
        None => Ok(Version::Missing),
        Some(s) if s.is_file() => Ok(Version::File(
            s.into(),
            digest(remote.sftp.open(Path::new(path))?)?,
        )),
        Some(_) => Ok(Version::Other),
    }
}

enum Publication {
    Saved(Stamp, Option<Recovery>),
    Conflict(Version),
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
    process: EditorProcess,
    window_marker: String,
    start: Instant,
    last: Revision,
    candidate: Option<(Revision, Instant)>,
    changed_at: Instant,
    was_locked: bool,
    saw_window: bool,
    closed_at: Option<Instant>,
    finish: bool,
    retry_at: Instant,
    last_error: String,
}

pub enum Update {
    Waiting,
    Saved(String),
    Conflict(String, bool),
    Failed(String),
    Finished(String),
}

impl Editing {
    pub fn start(remote: &Remote, base: &Path, path: String, name: String) -> Result<Self> {
        let opener = if supported(&name) {
            open_default
        } else {
            choose_application
        };
        Self::open_with(remote, base, path, name, opener)
    }

    fn open_with(
        remote: &Remote,
        base: &Path,
        path: String,
        name: String,
        opener: impl FnOnce(&Path) -> Result<EditorProcess>,
    ) -> Result<Self> {
        let snapshot = remote.locks()?.read_file(&path).lock()?;
        let original_stat = remote.sftp.lstat(Path::new(&path))?;
        if !original_stat.is_file() {
            return Err(failure("只能打开普通文件。"));
        }
        let base = base.join("edits");
        fs::create_dir_all(&base)?;
        let folder = base.join(unique_id());
        fs::create_dir(&folder)?;
        let result = (|| {
            let contents = folder.join("file");
            fs::create_dir(&contents)?;
            local_child(&contents, &name)?;
            let window_marker = format!("SftPier-{}", unique_id());
            let original = Path::new(&name);
            let stem = original
                .file_stem()
                .and_then(|part| part.to_str())
                .unwrap_or("document");
            let stem: String = stem.chars().take(60).collect();
            // Preserve both unknown suffixes and extensionless names for Open With.
            let local_name = match original.extension().and_then(|part| part.to_str()) {
                Some(ext) => format!("{stem} [{window_marker}].{ext}"),
                None => format!("[{window_marker}] {name}"),
            };
            let file = local_child(&contents, &local_name)?;
            let mut input = remote.sftp.open(Path::new(&path))?;
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&file)?;
            stream(&mut input, &mut output, &Stop::default(), &mut |_| {})?;
            output.sync_all()?;
            drop(output);
            drop(input);
            let last = revision(&file)?;
            drop(snapshot);
            let recovery = Recovery { remote: path, name };
            crate::config::atomic_json(&folder.join("recovery.json"), &recovery)?;
            let process = opener(&file)?;
            let now = Instant::now();
            Ok(Self {
                stamp: Stamp::from(&original_stat),
                save: Save::Automatic,
                recovery,
                folder: folder.clone(),
                file,
                process,
                window_marker,
                start: now,
                last,
                candidate: None,
                changed_at: now,
                was_locked: false,
                saw_window: false,
                closed_at: None,
                finish: false,
                retry_at: now,
                last_error: String::new(),
            })
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(folder);
        }
        result
    }

    pub fn location(&self) -> String {
        self.file.display().to_string()
    }

    pub fn finish(&mut self) {
        self.finish = true;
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

    pub fn poll(&mut self, remote: &mut Remote) -> Update {
        match self.step(remote) {
            Ok(update) => update,
            Err(e) => {
                self.retry_at = Instant::now() + Duration::from_secs(2);
                let message = format!("{} · 本地副本：{}", e, self.file.display());
                if self.last_error == message {
                    return Update::Waiting;
                }
                self.last_error.clone_from(&message);
                Update::Failed(message)
            }
        }
    }

    fn step(&mut self, remote: &mut Remote) -> Result<Update> {
        let now = Instant::now();
        if now < self.retry_at || matches!(self.save, Save::Pending(_)) {
            return Ok(Update::Waiting);
        }

        let window = editor_window(&self.window_marker);
        self.saw_window |= window;
        let unoccupied = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&self.file)
            .is_ok();
        self.was_locked |= !unoccupied;
        let current = match revision(&self.file) {
            Ok(current) => current,
            Err(e) if !unoccupied && matches!(e.raw_os_error(), Some(2 | 5 | 32 | 33)) => {
                self.candidate = None;
                self.closed_at = None;
                return Ok(Update::Waiting);
            }
            Err(e) => return Err(e.into()),
        };
        if current != self.last && !self.candidate.is_some_and(|(r, _)| r == current) {
            self.changed_at = now;
            self.candidate = Some((current, now));
        }
        if current.hash != self.last.hash {
            if !self.candidate.is_some_and(|(_, at)| at.elapsed() >= SETTLE) {
                return Ok(Update::Waiting);
            }
            remote.ensure_connected()?;
            let outcome = self.upload(remote, current)?;
            if matches!(outcome, Update::Waiting | Update::Conflict(..)) {
                return Ok(outcome);
            }
            self.save = Save::Automatic;
            self.last = current;
            self.candidate = None;
            self.last_error.clear();
            return Ok(outcome);
        }
        self.save = Save::Automatic;
        self.last = current;
        self.candidate = None;

        let tracked_closed = if self.saw_window {
            !window
        } else if self.process.running().is_some() {
            self.process.running() == Some(false)
        } else {
            self.was_locked
        };
        if !unoccupied
            || (!self.finish && (!tracked_closed || now.duration_since(self.start) < STARTUP))
        {
            self.closed_at = None;
            return Ok(Update::Waiting);
        }
        let ready = *self.closed_at.get_or_insert(now);
        if now.duration_since(ready) < SETTLE || now.duration_since(self.changed_at) < SETTLE {
            return Ok(Update::Waiting);
        }
        self.clean()?;
        Ok(Update::Finished(self.recovery.name.clone()))
    }

    fn upload(&mut self, remote: &Remote, current: Revision) -> Result<Update> {
        let source = &self.recovery.remote;
        let directory = parent(source, remote.platform);
        // Keep the baseline check, publication and cleanup in one critical section.
        let temp = join(directory, &format!(".sftpier-{}.pending", unique_id()));
        let mut locks = remote.locks()?;
        locks.tree(&temp);
        if let Save::As(name) = &self.save {
            crate::remote::require_leaf(name)?;
            locks.read_file(source).tree(&join(directory, name));
        } else {
            locks.tree(source);
        }
        let Some(_lock) = locks.try_lock()? else {
            // Poll again with the same revision and any outstanding overwrite approval.
            return Ok(Update::Waiting);
        };
        let stat = inspect(remote, source)?;
        let expected = match &self.save {
            Save::Automatic => Version::File(self.stamp, self.last.hash),
            Save::Overwrite(approved) => *approved,
            Save::As(name) => {
                if remote.exists(&join(directory, name))? {
                    self.save = Save::Automatic;
                    return Err(failure("另存名称已存在，请选择其他名称。"));
                }
                Version::Missing
            }
            Save::Pending(_) => unreachable!(),
        };
        if !matches!(self.save, Save::As(_)) {
            let same = match (expected, stat.as_ref()) {
                (Version::File(stamp, _), Some(s)) => s.is_file() && stamp == s.into(),
                (Version::Missing, None) => true,
                _ => false,
            };
            if !same {
                return Ok(self.conflict(version(remote, source, stat.as_ref())?));
            }
        }
        let mut local = File::open(&self.file)?;
        let output = remote.exclusive(&temp, 0o600)?;
        let result = (|| {
            let mut output = output;
            let mut hash = Sha256::new();
            let mut buffer = vec![0u8; 128 * 1024];
            loop {
                let n = local.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                output.write_all(&buffer[..n])?;
                hash.update(&buffer[..n]);
            }
            output.close()?;
            if Hash::from(hash.finalize()) != current.hash {
                return Err(failure("文件仍在保存，稍后重试。"));
            }
            remote.sftp.setstat(
                Path::new(&temp),
                ssh2::FileStat {
                    size: None,
                    uid: None,
                    gid: None,
                    perm: stat
                        .as_ref()
                        .filter(|s| s.is_file())
                        .and_then(|s| s.perm)
                        .map(|mode| mode & 0o777),
                    atime: None,
                    mtime: None,
                },
            )?;
            let stamp = Stamp::from(&remote.sftp.lstat(Path::new(&temp))?);
            if let Save::As(name) = &self.save {
                let dest = join(directory, name);
                publish_new(remote, &temp, &dest)?;
                return Ok(Publication::Saved(
                    stamp,
                    Some(Recovery {
                        remote: dest,
                        name: name.clone(),
                    }),
                ));
            }
            // Recheck immediately before publication, including same-second, same-size edits.
            let observed = version(remote, source, inspect(remote, source)?.as_ref())?;
            if observed != expected {
                return Ok(Publication::Conflict(observed));
            }
            if observed == Version::Missing {
                publish_new(remote, &temp, source)?;
            } else {
                atomic_replace(&remote.session, &temp, source)?;
            }
            Ok(Publication::Saved(stamp, None))
        })();
        if !matches!(result, Ok(Publication::Saved(..))) {
            let _ = remote.sftp.unlink(Path::new(&temp));
        }
        let (stamp, recovery) = match result? {
            Publication::Conflict(observed) => return Ok(self.conflict(observed)),
            Publication::Saved(stamp, recovery) => (stamp, recovery),
        };
        self.stamp = stamp;
        if let Some(recovery) = recovery {
            self.recovery = recovery;
            self.save = Save::Automatic;
            crate::config::atomic_json(&self.folder.join("recovery.json"), &self.recovery)?;
        }
        Ok(Update::Saved(self.recovery.name.clone()))
    }

    fn clean(&self) -> io::Result<()> {
        fs::remove_dir_all(&self.folder)
    }
}

fn publish_new(remote: &Remote, temp: &str, target: &str) -> Result<()> {
    remote.sftp.rename(
        Path::new(temp),
        Path::new(target),
        Some(ssh2::RenameFlags::empty()),
    )?;
    Ok(())
}

pub(crate) fn supported(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "txt"
                    | "log"
                    | "md"
                    | "csv"
                    | "tsv"
                    | "json"
                    | "toml"
                    | "yaml"
                    | "yml"
                    | "xml"
                    | "ini"
                    | "conf"
                    | "cfg"
                    | "jpg"
                    | "jpeg"
                    | "png"
                    | "gif"
                    | "bmp"
                    | "webp"
                    | "tif"
                    | "tiff"
                    | "pdf"
            )
        })
}

pub(crate) fn unique_id() -> String {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{:x}-{stamp:x}-{:x}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    )
}

fn digest(input: impl Read) -> io::Result<Hash> {
    digest_with_stop(input, None)
}

pub(crate) fn digest_with_stop(mut input: impl Read, stop: Option<&Stop>) -> io::Result<Hash> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 128 * 1024];
    loop {
        if stop.is_some_and(Stop::cancelled) {
            return Err(io::Error::other("传输已取消。"));
        }
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(hash.finalize().into())
}

fn revision(path: &Path) -> io::Result<Revision> {
    let mut input = File::open(path)?;
    let meta = input.metadata()?;
    let hash = digest(&mut input)?;
    Ok(Revision {
        modified: meta.modified()?,
        len: meta.len(),
        hash,
    })
}

struct EditorProcess(isize);

impl EditorProcess {
    fn running(&self) -> Option<bool> {
        if self.0 == 0 {
            return None;
        }
        match unsafe { WaitForSingleObject(self.0 as HANDLE, 0) } {
            WAIT_OBJECT_0 => Some(false),
            WAIT_TIMEOUT => Some(true),
            _ => None,
        }
    }
}

impl Drop for EditorProcess {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                CloseHandle(self.0 as HANDLE);
            }
        }
    }
}

fn choose_application(path: &Path) -> Result<EditorProcess> {
    let file: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let info = OPENASINFO {
        pcszFile: file.as_ptr(),
        oaifInFlags: OAIF_EXEC | OAIF_HIDE_REGISTRATION,
        ..Default::default()
    };
    let _ole = unsafe { crate::drop_target::Ole::init()? };
    let hr = unsafe { SHOpenWithDialog(std::ptr::null_mut(), &info) };
    match hr {
        S_OK => Ok(EditorProcess(0)),
        code if code == S_FALSE || code == 0x800704C7_u32 as i32 => {
            Err(io::Error::from(io::ErrorKind::Interrupted).into())
        }
        _ => Err(failure(format!("Windows 打开方式失败（0x{hr:08X}）。"))),
    }
}

fn open_default(path: &Path) -> Result<EditorProcess> {
    let file: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let directory: Vec<_> = path
        .parent()
        .unwrap()
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let verb = wide("open");
    unsafe {
        let _ole = crate::drop_target::Ole::init()?;
        let mut launch = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            lpVerb: verb.as_ptr(),
            lpFile: file.as_ptr(),
            lpDirectory: directory.as_ptr(),
            nShow: SW_SHOWNORMAL,
            ..Default::default()
        };
        if ShellExecuteExW(&mut launch) == 0 {
            return Err(failure(format!(
                "无法用 Windows 文件关联打开：{}",
                io::Error::last_os_error()
            )));
        }
        Ok(EditorProcess(launch.hProcess as isize))
    }
}

fn editor_window(name: &str) -> bool {
    unsafe extern "system" fn find(hwnd: HWND, param: LPARAM) -> windows_sys::core::BOOL {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let data = &mut *(param as *mut (&str, bool));
        let n = GetWindowTextLengthW(hwnd);
        if n <= 0 {
            return 1;
        }
        let mut title = vec![0; n as usize + 1];
        let n = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32);
        if String::from_utf16_lossy(&title[..n as usize]).contains(data.0) {
            data.1 = true;
            return 0;
        }
        1
    }
    let mut match_window = (name, false);
    unsafe {
        EnumWindows(
            Some(find),
            (&mut match_window as *mut (&str, bool)) as isize,
        );
    }
    match_window.1
}

// Libssh2's Rust wrapper lacks the OpenSSH atomic rename API. Use a separate SFTP
// subsystem channel so the ordinary SFTP handle never sees these packets.
pub(crate) fn atomic_replace(session: &Session, from: &str, to: &str) -> Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Profile;
    use zeroize::Zeroizing;

    #[test]
    #[ignore = "requires project-local loopback SFTP fixture"]
    fn unknown_files_keep_their_suffix_and_upload_changes() -> Result<()> {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".work")
            .join(unique_id());
        fs::create_dir(&base)?;
        let profile = Profile::new(
            "shared".into(),
            "127.0.0.1".into(),
            std::env::var("SFTPIER_FIXTURE_PORT")?.parse()?,
            "fixture".into(),
            "/".into(),
            Zeroizing::new("loopback-fixture".into()),
            None,
        )?;
        let mut a = Remote::connect(&profile, &base)?;
        let b = Remote::connect(&profile, &base)?;
        let dir = join("/", &unique_id());
        a.sftp.mkdir(Path::new(&dir), 0o700)?;
        for name in ["Dockerfile", "settings.unknown", ".env"] {
            assert!(!supported(name));
            let path = join(&dir, name);
            a.exclusive(&path, 0o600)?.close()?;
            let mut edit = Editing::open_with(&a, &base, path.clone(), name.into(), |file| {
                assert!(
                    file.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .ends_with(name.split('.').next_back().unwrap())
                );
                Ok(EditorProcess(0))
            })?;
            fs::write(&edit.file, b"edited")?;
            assert!(matches!(edit.poll(&mut a), Update::Waiting));
            edit.candidate.as_mut().unwrap().1 -= SETTLE;
            assert!(matches!(edit.poll(&mut a), Update::Saved(_)));
            assert_eq!(
                digest(b.sftp.open(Path::new(&path))?)?,
                Hash::from(Sha256::digest(b"edited"))
            );
            edit.clean()?;
            let cancelled = Editing::open_with(&a, &base, path.clone(), name.into(), |_| {
                Err(io::Error::from(io::ErrorKind::Interrupted).into())
            });
            assert!(cancelled.is_err());
            assert!(fs::read_dir(base.join("edits"))?.next().is_none());
            a.sftp.unlink(Path::new(&path))?;
        }
        a.delete_tree(&dir, 0)?;
        fs::remove_dir_all(base)?;
        Ok(())
    }

    #[test]
    #[ignore = "requires project-local loopback SFTP fixture"]
    fn concurrent_saves_publish_one_version_and_keep_the_other_copy() -> Result<()> {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".work")
            .join(unique_id());
        fs::create_dir(&base)?;
        let profile = Profile::new(
            "shared".into(),
            "127.0.0.1".into(),
            std::env::var("SFTPIER_FIXTURE_PORT")?.parse()?,
            "fixture".into(),
            "/".into(),
            Zeroizing::new("loopback-fixture".into()),
            None,
        )?;
        let mut a = Remote::connect(&profile, &base)?;
        let mut b = Remote::connect(&profile, &base)?;
        let dir = join("/", &unique_id());
        a.sftp.mkdir(Path::new(&dir), 0o700)?;
        let path = join(&dir, "shared.txt");
        let mut file = a.exclusive(&path, 0o600)?;
        file.write_all(b"000")?;
        file.close()?;
        let prepare = |remote: &mut Remote, bytes: &[u8]| -> Result<Editing> {
            let mut edit =
                Editing::open_with(remote, &base, path.clone(), "shared.txt".into(), |_| {
                    Ok(EditorProcess(0))
                })?;
            fs::write(&edit.file, bytes)?;
            assert!(matches!(edit.poll(remote), Update::Waiting));
            edit.candidate.as_mut().unwrap().1 -= SETTLE;
            Ok(edit)
        };
        let mut first = prepare(&mut a, b"111")?;
        let mut second = prepare(&mut b, b"222")?;
        let guard = a.locks()?.tree(&path).lock()?;
        assert!(matches!(second.poll(&mut b), Update::Waiting));
        drop(guard);

        let barrier = std::sync::Barrier::new(2);
        let save = |edit: &mut Editing, remote: &mut Remote| {
            barrier.wait();
            for _ in 0..100 {
                match edit.poll(remote) {
                    Update::Waiting => std::thread::sleep(Duration::from_millis(20)),
                    Update::Saved(_) => return true,
                    Update::Conflict(_, true) => return false,
                    Update::Failed(e) => panic!("{e}"),
                    _ => panic!("unexpected edit state"),
                }
            }
            panic!("timed out saving concurrent edits");
        };
        let (one, two) = std::thread::scope(|scope| {
            let worker = scope.spawn(|| save(&mut first, &mut a));
            let two = save(&mut second, &mut b);
            (worker.join().unwrap(), two)
        });
        assert_ne!(one, two);
        let (saved, pending) = if one {
            (b"111", b"222")
        } else {
            (b"222", b"111")
        };
        assert_eq!(
            digest(a.sftp.open(Path::new(&path))?)?,
            Hash::from(Sha256::digest(saved))
        );
        let loser = if one { &second } else { &first };
        assert_eq!(fs::read(&loser.file)?, pending);
        assert_eq!(a.entries(&dir)?.0.len(), 1);
        a.delete_tree(&dir, 0)?;
        fs::remove_dir_all(base)?;
        Ok(())
    }

    #[test]
    #[ignore = "requires project-local loopback SFTP fixture"]
    fn edited_content_is_uploaded_conflicts_are_preserved_and_read_only_is_cleaned() {
        let port = std::env::var("SFTPIER_FIXTURE_PORT")
            .unwrap()
            .parse()
            .unwrap();
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".work")
            .join(format!("edit-test-{}", std::process::id()));
        fs::create_dir(&base).unwrap();
        let profile = Profile::new(
            "test".into(),
            "127.0.0.1".into(),
            port,
            "fixture".into(),
            "/".into(),
            Zeroizing::new("loopback-fixture".into()),
            None,
        )
        .unwrap();
        let mut remote = Remote::connect(&profile, &base).unwrap();
        let name = format!("editing-{}.txt", std::process::id());
        let target = join("/", &name);
        let mut file = remote.exclusive(&target, 0o600).unwrap();
        file.write_all(b"one").unwrap();
        file.close().unwrap();
        let mut edit = Editing::open_with(&remote, &base, target.clone(), name.clone(), |_| {
            Ok(EditorProcess(0))
        })
        .unwrap();
        remote
            .session
            .disconnect(None, "test idle edit", None)
            .unwrap();
        fs::write(&edit.file, b"two").unwrap();
        assert!(matches!(edit.poll(&mut remote), Update::Waiting));
        edit.candidate.as_mut().unwrap().1 -= SETTLE;
        assert!(matches!(edit.poll(&mut remote), Update::Saved(_)));
        assert_eq!(
            digest(remote.sftp.open(Path::new(&target)).unwrap()).unwrap(),
            Hash::from(Sha256::digest(b"two"))
        );
        edit.finish();
        assert!(matches!(edit.poll(&mut remote), Update::Waiting));
        edit.changed_at -= SETTLE;
        *edit.closed_at.as_mut().unwrap() -= SETTLE;
        assert!(matches!(edit.poll(&mut remote), Update::Finished(_)));
        assert!(!edit.file.exists());
        let mut viewer = Editing::open_with(&remote, &base, target.clone(), name.clone(), |_| {
            Ok(EditorProcess(0))
        })
        .unwrap();
        viewer.finish();
        assert!(matches!(viewer.poll(&mut remote), Update::Waiting));
        viewer.changed_at -= SETTLE;
        *viewer.closed_at.as_mut().unwrap() -= SETTLE;
        assert!(matches!(viewer.poll(&mut remote), Update::Finished(_)));
        assert_eq!(
            digest(remote.sftp.open(Path::new(&target)).unwrap()).unwrap(),
            Hash::from(Sha256::digest(b"two"))
        );
        let mut conflict = Editing::open_with(&remote, &base, target.clone(), name, |_| {
            Ok(EditorProcess(0))
        })
        .unwrap();
        let mut outside = remote.sftp.create(Path::new(&target)).unwrap();
        outside.write_all(b"outside").unwrap();
        outside.close().unwrap();
        fs::write(&conflict.file, b"local").unwrap();
        assert!(matches!(conflict.poll(&mut remote), Update::Waiting));
        conflict.candidate.as_mut().unwrap().1 -= SETTLE;
        assert!(matches!(
            conflict.poll(&mut remote),
            Update::Conflict(_, true)
        ));
        assert!(matches!(conflict.poll(&mut remote), Update::Waiting));
        assert_eq!(fs::read(&conflict.file).unwrap(), b"local");
        assert_eq!(
            digest(remote.sftp.open(Path::new(&target)).unwrap()).unwrap(),
            Hash::from(Sha256::digest(b"outside"))
        );
        // A second writer changing the file while the dialog is open needs new consent.
        let mut outside = remote.sftp.create(Path::new(&target)).unwrap();
        outside.write_all(b"OUTSIDE").unwrap();
        outside.close().unwrap();
        conflict.resolve(None);
        assert!(matches!(
            conflict.poll(&mut remote),
            Update::Conflict(_, true)
        ));
        conflict.resolve(None);
        assert!(matches!(conflict.poll(&mut remote), Update::Saved(_)));
        let mut stamp = remote.sftp.lstat(Path::new(&target)).unwrap();
        stamp.mtime = stamp.mtime.map(|t| t - 60);
        stamp.size = None;
        stamp.perm = None;
        stamp.uid = None;
        stamp.gid = None;
        remote.sftp.setstat(Path::new(&target), stamp).unwrap();
        fs::write(&conflict.file, b"new version").unwrap();
        assert!(matches!(conflict.poll(&mut remote), Update::Waiting));
        conflict.candidate.as_mut().unwrap().1 -= SETTLE;
        assert!(matches!(
            conflict.poll(&mut remote),
            Update::Conflict(_, true)
        ));
        let copy = format!("copy-{}.txt", std::process::id());
        conflict.resolve(Some(copy.clone()));
        assert!(matches!(conflict.poll(&mut remote), Update::Saved(n) if n == copy));
        assert_eq!(
            digest(remote.sftp.open(Path::new(&target)).unwrap()).unwrap(),
            Hash::from(Sha256::digest(b"local"))
        );
        assert_eq!(
            digest(
                remote
                    .sftp
                    .open(Path::new(&conflict.recovery.remote))
                    .unwrap()
            )
            .unwrap(),
            Hash::from(Sha256::digest(b"new version"))
        );
        remote
            .sftp
            .unlink(Path::new(&conflict.recovery.remote))
            .unwrap();
        remote.sftp.unlink(Path::new(&target)).unwrap();
        fs::remove_dir_all(base).unwrap();
    }
}
