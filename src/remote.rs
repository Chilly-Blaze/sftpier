use crate::{
    config::{Endpoint, Platform, Profile, atomic_json},
    editor::{Editing, Update},
    transfer::{self, Progress, Stop, Transfer},
};
use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use ssh2::{ErrorCode, FileStat, HashType, OpenFlags, OpenType, RenameFlags, Session, Sftp};
use std::{
    error::Error,
    io,
    net::{TcpStream, ToSocketAddrs},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

mod jump;
mod key;
mod locks;

pub type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;
const HEARTBEAT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub stat: FileStat,
}

impl Entry {
    pub fn dir(&self) -> bool {
        self.stat.is_dir()
    }
    pub fn file(&self) -> bool {
        self.stat.is_file()
    }
}

#[derive(Debug)]
pub struct Directory {
    pub path: String,
    pub entries: Vec<Entry>,
    pub skipped: usize,
    pub platform: Platform,
}

pub fn join(parent: &str, name: &str) -> String {
    format!("{}/{name}", parent.trim_end_matches('/'))
}

pub fn parent(path: &str, platform: Platform) -> &str {
    let trimmed = path.trim_end_matches('/');
    let drive_root = |path: &str| {
        platform == Platform::Windows
            && drive(path.strip_prefix('/').unwrap_or(path))
            && path.ends_with(':')
    };
    if drive_root(trimmed) {
        return path;
    }
    match trimmed.rsplit_once('/') {
        Some((prefix, _)) if drive_root(prefix) => &path[..prefix.len() + 1],
        Some((prefix, _)) if !prefix.is_empty() => prefix,
        _ => "/",
    }
}

fn drive(path: &str) -> bool {
    matches!(path.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic())
}

pub fn windows_path(path: &str) -> String {
    let mut path = path.replace('\\', "/");
    if drive(&path) {
        path.insert(0, '/');
    }
    if path.len() == 3 && path.starts_with('/') && drive(&path[1..]) {
        path.push('/');
    }
    path
}

pub fn valid_leaf(name: &str) -> bool {
    !name.is_empty() && !matches!(name, "." | "..") && !name.contains(['/', '\\', '\0'])
}

pub fn failure(message: impl Into<String>) -> Box<dyn Error + Send + Sync> {
    io::Error::other(message.into()).into()
}

pub struct Remote {
    pub(crate) sftp: Sftp,
    pub(crate) session: Session,
    pub(crate) platform: Platform,
    pub(crate) profile: Profile,
    base: PathBuf,
    interrupted: std::cell::Cell<bool>,
    events: Option<Sender<Event>>,
}

#[derive(Clone, Copy)]
pub(crate) enum HostPolicy {
    Remember,
    RequireKnown,
    Probe,
}

/// Check the actual SFTP service without saving a profile or a first-use pin.
pub fn probe(profile: &Profile, base: &Path) -> Result<()> {
    let remote = Remote::open(profile, base, HostPolicy::Probe)?;
    remote
        .sftp
        .opendir(Path::new(&profile.path))
        .map_err(|e| failure(format!("无法打开远程路径：{e}")))?;
    Ok(())
}

impl Remote {
    pub(crate) fn connect(profile: &Profile, base: &Path) -> Result<Self> {
        Self::open(profile, base, HostPolicy::Remember)
    }

    fn open(profile: &Profile, base: &Path, policy: HostPolicy) -> Result<Self> {
        let session = authenticated_session(profile, base, 12_000, policy)?;
        session.set_keepalive(true, HEARTBEAT.as_secs() as u32);
        let sftp = session
            .sftp()
            .map_err(|e| failure(format!("无法启动 SFTP：{e}")))?;
        Ok(Self {
            sftp,
            session,
            platform: profile.platform,
            profile: profile.clone(),
            base: base.to_owned(),
            interrupted: std::cell::Cell::new(false),
            events: None,
        })
    }

    // Require a round trip before starting work. A successful keepalive write alone
    // cannot detect a half-open TCP connection. Never replay a partial mutation.
    pub(crate) fn ensure_connected(&mut self) -> Result<()> {
        self.ensure_connected_if(|| Ok(()))
    }

    pub(crate) fn ensure_connected_if(&mut self, check: impl FnOnce() -> Result<()>) -> Result<()> {
        let reconnect = !self.reachable();
        check()?;
        if reconnect {
            self.reconnect()?;
        }
        Ok(())
    }

    fn reachable(&self) -> bool {
        !self.interrupted()
            && match self.sftp.stat(Path::new(".")) {
                Ok(_) => true,
                Err(e) => matches!(e.code(), ErrorCode::SFTP(code) if code != 6 && code != 7),
            }
    }

    fn reconnect(&mut self) -> Result<()> {
        self.interrupt();
        let mut next = Self::open(&self.profile, &self.base, HostPolicy::RequireKnown)?;
        next.platform = self.platform;
        next.events = self.events.take();
        *self = next;
        if let Some(events) = &self.events {
            let _ = events.send(Event::Connection(true));
        }
        Ok(())
    }

    pub(crate) fn interrupted(&self) -> bool {
        self.interrupted.get()
    }

    pub(crate) fn interrupt(&self) {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock::{SD_BOTH, shutdown};
        if self.interrupted.replace(true) {
            return;
        }
        if let Some(events) = &self.events {
            let _ = events.send(Event::Connection(false));
        }
        unsafe { shutdown(self.session.as_raw_socket() as usize, SD_BOTH) };
    }

    pub(crate) fn transfer_socket(&self) -> io::Result<TcpStream> {
        use std::os::windows::io::{AsRawSocket, BorrowedSocket};
        let socket = unsafe { BorrowedSocket::borrow_raw(self.session.as_raw_socket()) };
        Ok(TcpStream::from(socket.try_clone_to_owned()?))
    }

    fn browse(&mut self, path: &str) -> Result<Directory> {
        // Invalid UTF-8 panics in upstream ssh2, and yields an empty path
        // in the package-local build. Neither is a usable remote path.
        let resolved = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.sftp.realpath(Path::new(path))
        })) {
            Ok(Ok(path)) if !path.as_os_str().is_empty() => path,
            Ok(Err(error)) => return Err(error.into()),
            _ => return Err(failure("服务器返回的远程路径无法以 UTF-8 表示。")),
        };
        // Older profiles have no platform field, so also recognize a drive path
        // when the server itself returns one without a leading slash.
        let raw = resolved.to_str().unwrap_or_default();
        let platform = if drive(raw) {
            Platform::Windows
        } else {
            self.platform
        };
        let normalized;
        let path = if platform == Platform::Windows {
            normalized = windows_path(raw);
            normalized.as_str()
        } else {
            raw
        };
        let path = Some(path)
            .filter(|s| s.starts_with('/') && !s.contains(['\\', '\0']))
            .ok_or_else(|| failure("服务器返回了无效的绝对路径。"))?;
        let trimmed = path.trim_end_matches('/');
        let path = if trimmed.is_empty() {
            "/".into()
        } else if platform == Platform::Windows {
            windows_path(trimmed)
        } else {
            trimmed.into()
        };
        let (entries, skipped) = self.entries(&path)?;
        self.platform = platform;
        Ok(Directory {
            path,
            entries,
            skipped,
            platform,
        })
    }

    pub(crate) fn exclusive(&self, path: &str, mode: i32) -> Result<ssh2::File> {
        Ok(self.sftp.open_mode(
            path,
            OpenFlags::WRITE | OpenFlags::EXCLUSIVE,
            mode,
            OpenType::File,
        )?)
    }

    pub(crate) fn exists(&self, path: &str) -> Result<bool> {
        match self.sftp.lstat(Path::new(path)) {
            Ok(_) => Ok(true),
            Err(e) if is_missing(&e) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) fn upload_conflict(
        &self,
        name: &str,
        overwrite: bool,
        directory: bool,
        stop: &Stop,
    ) -> Result<transfer::CollisionChoice> {
        let events = self
            .events
            .as_ref()
            .ok_or_else(|| failure(format!("目标已存在：{name}")))?;
        let (reply, answer) = mpsc::channel();
        events
            .send(Event::UploadConflict {
                name: name.into(),
                overwrite,
                directory,
                reply,
            })
            .map_err(|_| failure("传输已取消。"))?;
        loop {
            transfer::check_stop(stop)?;
            match answer.recv_timeout(Duration::from_millis(100)) {
                Ok(choice) => return Ok(choice),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(failure("传输已取消。")),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn mutate(&self, directory: &str, action: Mutation) -> Result<(String, &'static str)> {
        match action {
            Mutation::Create(name) => {
                require_leaf(&name)?;
                let path = join(directory, &name);
                let _lock = self.locks()?.tree(&path).lock()?;
                self.exclusive(&path, 0o644)?.close()?;
                Ok((name, "已新建文件"))
            }
            Mutation::Rename { from, to } => {
                require_leaf(&from)?;
                require_leaf(&to)?;
                if from == to {
                    return Ok((to, "名称保持原样"));
                }
                let source = join(directory, &from);
                let target = join(directory, &to);
                let _lock = self.locks()?.tree(&source).tree(&target).lock()?;
                if self.exists(&target)? {
                    return Err(failure("目标名称已存在。"));
                }
                self.sftp.rename(
                    Path::new(&source),
                    Path::new(&target),
                    Some(RenameFlags::empty()),
                )?;
                Ok((to, "已重命名"))
            }
            Mutation::Copy(name) => {
                require_leaf(&name)?;
                let source = join(directory, &name);
                let _source = self.locks()?.tree(&source).lock()?;
                let stat = self.sftp.lstat(Path::new(&source))?;
                for index in 1..=10_000 {
                    let candidate = copy_name(&name, stat.is_dir(), index);
                    let target = join(directory, &candidate);
                    let _target = self.locks()?.tree(&target).lock()?;
                    if self.exists(&target)? {
                        continue;
                    }
                    let mut created = Vec::new();
                    if let Err(e) = self.copy_tree(&source, &target, &mut created, 0) {
                        for (path, is_dir) in created.iter().rev() {
                            let _ = if *is_dir {
                                self.sftp.rmdir(Path::new(path))
                            } else {
                                self.sftp.unlink(Path::new(path))
                            };
                        }
                        return Err(e);
                    }
                    return Ok((candidate, "已复制"));
                }
                Err(failure("无法分配副本名称。"))
            }
            Mutation::Delete(names) => {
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
                    if last.elapsed() >= interval
                        && let Some(events) = &self.events
                    {
                        let message = match step {
                            DeleteStep::Server => {
                                format!("服务器正在删除… · {} 秒", started.elapsed().as_secs())
                            }
                            DeleteStep::Checking | DeleteStep::Removed => {
                                format!("正在删除… · 已删除 {removed} 项")
                            }
                        };
                        let _ = events.send(Event::Deleting(message));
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
        }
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
        if depth > 256 {
            return Err(failure("目录嵌套超过 256 层。"));
        }
        let target = Path::new(path);
        // A file reported by READDIR can be unlinked directly. Always lstat
        // before descending, even if the listing said it was a directory.
        let mut delete = || -> Result<()> {
            if matches!(kind, DeleteTarget::File) || !self.sftp.lstat(target)?.is_dir() {
                self.sftp.unlink(target)?;
                return Ok(());
            }
            if matches!(kind, DeleteTarget::Selected)
                && transfer::try_remove_directory(self, path, || {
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

    fn copy_tree(
        &self,
        source: &str,
        target: &str,
        created: &mut Vec<(String, bool)>,
        depth: u32,
    ) -> Result<()> {
        if depth > 256 {
            return Err(failure("目录嵌套超过 256 层。"));
        }
        let stat = self.sftp.lstat(Path::new(source))?;
        if stat.is_dir() {
            self.sftp.mkdir(Path::new(target), 0o700)?;
            created.push((target.to_owned(), true));
            let (entries, skipped) = self.entries(source)?;
            if skipped > 0 {
                return Err(failure("目录包含无法复制的文件名。"));
            }
            for entry in entries {
                self.copy_tree(
                    &join(source, &entry.name),
                    &join(target, &entry.name),
                    created,
                    depth + 1,
                )?;
            }
        } else if stat.is_file() {
            let mut input = self.sftp.open(Path::new(source))?;
            let mut output = self.exclusive(target, 0o600)?;
            created.push((target.to_owned(), false));
            io::copy(&mut input, &mut output)?;
            output.close()?;
        } else {
            return Err(failure(format!("无法复制链接或特殊文件：{source}")));
        }
        self.sftp.setstat(
            Path::new(target),
            FileStat {
                size: None,
                uid: None,
                gid: None,
                perm: stat.perm.map(|mode| mode & 0o777),
                atime: stat.atime,
                mtime: stat.mtime,
            },
        )?;
        Ok(())
    }

    pub(crate) fn entries(&self, path: &str) -> Result<(Vec<Entry>, usize)> {
        let (mut entries, skipped) = self.entries_checked(path, &mut || Ok(()))?;
        entries.sort_by(|a, b| {
            b.dir()
                .cmp(&a.dir())
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok((entries, skipped))
    }

    fn entries_checked(
        &self,
        path: &str,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<(Vec<Entry>, usize)> {
        let mut handle = self.sftp.opendir(Path::new(path))?;
        let mut entries = Vec::new();
        let mut skipped = 0;
        loop {
            check()?;
            // ssh2 consumes an entry before converting its bytes to a Windows PathBuf.
            // A non-UTF-8 name may panic during conversion. Continue with the next entry.
            let item = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle.readdir()));
            let (name, stat) = match item {
                Ok(Ok(item)) => item,
                Ok(Err(e))
                    if e.code() == ErrorCode::Session(-16) && e.message() == "no more files" =>
                {
                    break;
                }
                Ok(Err(e)) => return Err(e.into()),
                Err(_) => {
                    skipped += 1;
                    continue;
                }
            };
            let name = name.to_str().unwrap_or_default();
            if matches!(name, "." | "..") {
                continue;
            }
            if !valid_leaf(name) {
                skipped += 1;
                continue;
            }
            entries.push(Entry {
                name: name.to_owned(),
                stat,
            });
        }
        Ok((entries, skipped))
    }
}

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

fn is_missing(error: &ssh2::Error) -> bool {
    matches!(error.code(), ErrorCode::SFTP(2 | 10))
}

pub(crate) fn authenticated_session(
    profile: &Profile,
    base: &Path,
    timeout_ms: u32,
    policy: HostPolicy,
) -> Result<Session> {
    let stream = dial(profile)?;
    authenticate(stream, profile, base, timeout_ms, policy)
}

pub(crate) fn authenticate(
    stream: TcpStream,
    profile: &Profile,
    base: &Path,
    timeout_ms: u32,
    policy: HostPolicy,
) -> Result<Session> {
    let mut stream = stream;
    let mut route = String::new();
    for (i, hop) in profile.jumps.iter().enumerate() {
        let next = profile.jumps.get(i + 1).unwrap_or(&profile.target);
        route.push_str(&hop.address());
        let session = login(stream, hop, &route, base, timeout_ms, policy)
            .map_err(|e| failure(format!("第 {} 跳 {} 登录失败：{e}", i + 1, hop.address())))?;
        stream = jump::forward(session, next).map_err(|e| {
            failure(format!(
                "第 {} 跳 {} 无法转发到 {}：{e}",
                i + 1,
                hop.address(),
                next.address()
            ))
        })?;
        route.push_str(" → ");
    }
    route.push_str(&profile.target.address());
    login(stream, &profile.target, &route, base, timeout_ms, policy)
}

fn login(
    stream: TcpStream,
    profile: &Endpoint,
    route: &str,
    base: &Path,
    timeout_ms: u32,
    policy: HostPolicy,
) -> Result<Session> {
    let mut session = Session::new()?;
    session.set_tcp_stream(stream);
    session.set_timeout(timeout_ms);
    session
        .handshake()
        .map_err(|e| failure(format!("SSH 握手失败：{e}")))?;
    verify_host(&session, route, base, policy)?;
    if let Some(key) = &profile.key_file {
        authenticate_key(&session, &profile.user, key)?;
        return Ok(session);
    }
    let password = profile
        .password()
        .map_err(|e| failure(format!("无法解密保存的密码：{e}")))?;
    session
        .userauth_password(&profile.user, &password)
        .map_err(|e| failure(format!("SSH 认证失败，请编辑连接后重试。{e}")))?;
    Ok(session)
}

pub(crate) fn default_key() -> Option<PathBuf> {
    let folder = std::env::home_dir()?.join(".ssh");
    Some(
        ["id_rsa", "id_ed25519", "id_ecdsa"]
            .into_iter()
            .map(|name| folder.join(name))
            .find(|key| key.is_file())
            .unwrap_or_else(|| folder.join("id_rsa")),
    )
}

fn authenticate_key(session: &Session, user: &str, key: &Path) -> Result<()> {
    if !key.as_os_str().is_empty() {
        let expanded;
        let key = if let Ok(relative) = key.strip_prefix("~")
            && let Some(home) = std::env::home_dir()
        {
            expanded = home.join(relative);
            &expanded
        } else {
            key
        };
        if !key.is_file() {
            return Err(failure(format!("找不到 SSH 私钥文件：{}", key.display())));
        }
        return key::file(session, user, key);
    }
    if key::agent(session, user, None) {
        return Ok(());
    }
    if let Some(key) = default_key()
        && key.is_file()
    {
        return authenticate_key(session, user, &key);
    }
    Err(failure(
        "SSH 密钥认证失败。请将密钥加载到 SSH 代理，或选择 OpenSSH 或 RSA PEM 私钥文件。",
    ))
}

pub(crate) fn dial(profile: &Profile) -> Result<TcpStream> {
    if let Some(first) = profile.jumps.first() {
        return dial_endpoint(first)
            .map_err(|e| failure(format!("第 1 跳 {} 连接失败：{e}", first.address())));
    }
    dial_endpoint(&profile.target)
}

fn dial_endpoint(profile: &Endpoint) -> Result<TcpStream> {
    let (tx, rx) = mpsc::sync_channel(1);
    let host = profile
        .host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    let port = profile.port;
    let start = Instant::now();
    thread::spawn(move || {
        let result = (host.as_str(), port)
            .to_socket_addrs()
            .map(|addrs| addrs.collect::<Vec<_>>());
        let _ = tx.send(result);
    });
    let addresses = rx
        .recv_timeout(CONNECT_TIMEOUT)
        .map_err(|_| failure("主机名解析超时。"))?
        .map_err(|e| failure(format!("无法解析主机名：{e}")))?;
    let mut last = None;
    for address in addresses {
        let remaining = CONNECT_TIMEOUT.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            break;
        }
        match TcpStream::connect_timeout(&address, remaining.min(Duration::from_secs(3))) {
            Ok(stream) => return Ok(stream),
            Err(e) => last = Some(e),
        }
    }
    Err(failure(
        last.map(|e| format!("无法连接服务器：{e}"))
            .unwrap_or_else(|| "连接超时。".into()),
    ))
}

fn verify_host(session: &Session, endpoint: &str, base: &Path, policy: HostPolicy) -> Result<()> {
    let hash = session
        .host_key_hash(HashType::Sha256)
        .ok_or_else(|| failure("服务器未提供可校验的主机密钥。"))?;
    let fingerprint = format!("SHA256:{}", STANDARD_NO_PAD.encode(hash));
    let _lock = crate::config::data_lock(base)?;
    let path = base.join("known-hosts.json");
    let mut hosts = crate::config::known_hosts(base)?;
    match hosts.get(endpoint) {
        Some(expected) if expected != &fingerprint => Err(failure(format!(
            "服务器主机密钥已变更。连接已中止。\n{endpoint}\n已保存 {expected}\n当前 {fingerprint}"
        ))),
        Some(_) => Ok(()),
        None if matches!(policy, HostPolicy::Probe) => Ok(()),
        None if matches!(policy, HostPolicy::Remember) => {
            hosts.insert(endpoint.to_owned(), fingerprint);
            atomic_json(&path, &hosts)?;
            Ok(())
        }
        None => Err(failure("连接需要已保存的主机密钥。")),
    }
}

pub fn require_leaf(name: &str) -> Result<()> {
    if valid_leaf(name) {
        Ok(())
    } else {
        Err(failure("请输入有效名称，名称不能包含斜杠。"))
    }
}

pub(crate) fn copy_name(name: &str, directory: bool, index: u32) -> String {
    let (stem, ext) = if directory {
        (name, "")
    } else {
        name.rfind('.')
            .filter(|i| *i > 0)
            .map(|i| name.split_at(i))
            .unwrap_or((name, ""))
    };
    if index == 1 {
        format!("{stem}_copy{ext}")
    } else {
        format!("{stem}_copy_{index}{ext}")
    }
}

pub enum Mutation {
    Create(String),
    Rename { from: String, to: String },
    Copy(String),
    Delete(Vec<String>),
}

pub enum Command {
    Browse(String),
    Open {
        directory: String,
        name: String,
    },
    FinishEdit,
    ResolveEdit(Option<String>),
    KeepEdit,
    Mutate {
        directory: String,
        action: Mutation,
    },
    Transfer {
        current: String,
        transfer: Transfer,
        stop: Stop,
    },
}

pub enum Event {
    Ready(Directory, crate::monitor::Monitor),
    Connection(bool),
    Browsed(Directory),
    Changed {
        directory: Directory,
        name: String,
        action: &'static str,
    },
    Progress(Progress),
    Deleting(String),
    UploadConflict {
        name: String,
        overwrite: bool,
        directory: bool,
        reply: Sender<transfer::CollisionChoice>,
    },
    OpenCancelled,
    EditOpened(String),
    EditSaved(String),
    EditFinished(String),
    EditFailed(String),
    EditConflict(String, bool),
    EditKept(String),
    Transferred {
        count: usize,
        directory: Option<Directory>,
    },
    MutationFailed {
        directory: Option<Directory>,
        message: String,
    },
    Failed(String),
}

pub struct Worker {
    pub profile: Profile,
    pub commands: Sender<Command>,
    pub events: Receiver<Event>,
}

impl Worker {
    pub fn connect(profile: Profile, base: PathBuf) -> Self {
        let worker_profile = profile.clone();
        let (commands, inbox) = mpsc::channel();
        let (outbox, events) = mpsc::channel();
        thread::spawn(move || {
            let connected = Remote::connect(&profile, &base).and_then(|mut remote| {
                let directory = remote
                    .browse(&profile.path)
                    .map_err(|e| failure(format!("无法打开默认路径 {}：{e}", profile.path)))?;
                Ok((remote, directory))
            });
            let (mut remote, directory) = match connected {
                Ok(ready) => ready,
                Err(e) => {
                    let _ = outbox.send(Event::Failed(e.to_string()));
                    return;
                }
            };
            remote.events = Some(outbox.clone());
            let monitor = crate::monitor::Monitor::start(profile, base.clone(), directory.platform);
            if outbox.send(Event::Ready(directory, monitor)).is_err() {
                return;
            }
            let mut editing: Option<Editing> = None;
            let mut last_poll = Instant::now();
            let mut heartbeat = Instant::now();
            loop {
                if heartbeat.elapsed() >= HEARTBEAT {
                    if !remote.interrupted()
                        && (remote.session.keepalive_send().is_err() || !remote.reachable())
                    {
                        remote.interrupt();
                    }
                    heartbeat = Instant::now();
                }
                if let Some(edit) = &mut editing
                    && last_poll.elapsed() >= Duration::from_millis(350)
                {
                    last_poll = Instant::now();
                    let event = match edit.poll(&mut remote) {
                        Update::Waiting => None,
                        Update::Saved(name) => Some(Event::EditSaved(name)),
                        Update::Conflict(name, overwrite) => {
                            Some(Event::EditConflict(name, overwrite))
                        }
                        Update::Failed(message) => Some(Event::EditFailed(message)),
                        Update::Finished(name) => {
                            editing = None;
                            Some(Event::EditFinished(name))
                        }
                    };
                    if let Some(event) = event
                        && outbox.send(event).is_err()
                    {
                        return;
                    }
                }
                let mut wait = HEARTBEAT.saturating_sub(heartbeat.elapsed());
                if editing.is_some() {
                    wait = wait.min(Duration::from_millis(350));
                }
                let command = match inbox.recv_timeout(wait) {
                    Ok(command) => command,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                };
                if !matches!(
                    command,
                    Command::KeepEdit
                        | Command::FinishEdit
                        | Command::ResolveEdit(_)
                        | Command::Transfer { .. }
                ) && let Err(e) = remote.ensure_connected()
                {
                    if outbox
                        .send(Event::Failed(format!("重新连接失败：{e}")))
                        .is_err()
                    {
                        return;
                    }
                    continue;
                }
                let event = match command {
                    Command::Open { directory, name } => {
                        if editing.is_some() {
                            continue;
                        }
                        match Editing::start(&remote, &base, join(&directory, &name), name.clone())
                        {
                            Ok(edit) => {
                                editing = Some(edit);
                                Event::EditOpened(name)
                            }
                            Err(e)
                                if e.downcast_ref::<io::Error>().is_some_and(|err| {
                                    err.kind() == io::ErrorKind::Interrupted
                                }) =>
                            {
                                Event::OpenCancelled
                            }
                            Err(e) => Event::Failed(format!("打开失败：{e}")),
                        }
                    }
                    Command::ResolveEdit(name) => {
                        if let Some(edit) = &mut editing {
                            edit.resolve(name);
                        }
                        continue;
                    }
                    Command::KeepEdit => {
                        let Some(edit) = editing.take() else {
                            continue;
                        };
                        Event::EditKept(edit.location())
                    }
                    Command::FinishEdit => {
                        if let Some(edit) = &mut editing {
                            edit.finish();
                        }
                        continue;
                    }
                    Command::Browse(path) => match remote.browse(&path) {
                        Ok(dir) => Event::Browsed(dir),
                        Err(e) => Event::Failed(format!("无法打开 {path}：{e}")),
                    },
                    Command::Transfer {
                        current,
                        transfer,
                        stop,
                    } => match transfer::run(&mut remote, transfer, &stop, |progress| {
                        let _ = outbox.send(Event::Progress(progress));
                    }) {
                        Ok(count) => Event::Transferred {
                            count,
                            directory: if stop.cancelled() {
                                None
                            } else {
                                remote.browse(&current).ok()
                            },
                        },
                        Err(e) => Event::Failed(e.to_string()),
                    },
                    Command::Mutate { directory, action } => {
                        let deleting = matches!(action, Mutation::Delete(_));
                        match remote.mutate(&directory, action) {
                            Ok((name, action)) => match remote.browse(&directory) {
                                Ok(directory) => Event::Changed {
                                    directory,
                                    name,
                                    action,
                                },
                                Err(e) => Event::Failed(format!("{action} {name}，刷新失败：{e}")),
                            },
                            Err(e) if deleting => Event::MutationFailed {
                                directory: remote.browse(&directory).ok(),
                                message: format!("删除中断，部分项目可能已删除：{e}"),
                            },
                            Err(e) => Event::Failed(format!("远程操作失败：{e}")),
                        }
                    }
                };
                if outbox.send(event).is_err() {
                    return;
                }
            }
        });
        Self {
            profile: worker_profile,
            commands,
            events,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use zeroize::Zeroizing;

    #[test]
    fn posix_paths_and_leaf_validation() {
        assert_eq!(join("/", "示例"), "/示例");
        assert_eq!(join("/srv/a", "x"), "/srv/a/x");
        assert_eq!(parent("/srv/a", Platform::Linux), "/srv");
        assert_eq!(parent("/srv", Platform::Linux), "/");
        assert_eq!(parent("/", Platform::Linux), "/");
        assert_eq!(parent("/C:/", Platform::Linux), "/");
        assert_eq!(parent("/C:/", Platform::Windows), "/C:/");
        assert_eq!(parent("/C:/Users", Platform::Windows), "/C:/");
        assert_eq!(windows_path(r"D:\Users\Alex"), "/D:/Users/Alex");
        assert!(valid_leaf("实验 : 1"));
        for name in ["", ".", "..", "a/b", "a\\b", "a\0b"] {
            assert!(!valid_leaf(name));
        }
    }

    #[test]
    #[ignore = "requires project-local SFTP fixture with --jump"]
    fn two_jump_login_transfer_and_reconnect() -> Result<()> {
        use crate::config::Login;
        use std::io::{Read, Write};
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".work")
            .join(crate::editor::unique_id());
        fs::create_dir(&base)?;
        let password = || Zeroizing::new("loopback-fixture".to_string());
        let mut profile = Profile::new(
            "跳板".into(),
            "target.internal".into(),
            2200,
            "fixture".into(),
            "/".into(),
            password(),
            None,
        )?;
        profile.jumps = vec![
            Endpoint::new(
                "127.0.0.1".into(),
                std::env::var("SFTPIER_FIXTURE_PORT")?.parse()?,
                "fixture".into(),
                password(),
                None,
            )?,
            Endpoint::new(
                "jump.internal".into(),
                2222,
                "fixture".into(),
                Login::Key(std::env::var("SFTPIER_FIXTURE_KEY")?.into()),
                None,
            )?,
        ];
        let json = serde_json::to_string(&profile)?;
        assert!(!json.contains("loopback-fixture"));
        assert_eq!(profile, serde_json::from_str(&json)?);
        probe(&profile, &base)?;
        assert!(crate::config::known_hosts(&base)?.is_empty());
        let mut remote = Remote::connect(&profile, &base)?;
        let mut pins = crate::config::known_hosts(&base)?;
        assert_eq!(pins.len(), 3);
        let path = Path::new("/jump-transfer.bin");
        let payload = (0..=255u8)
            .cycle()
            .take(3 * 1024 * 1024)
            .collect::<Vec<_>>();
        let mut file = remote.sftp.create(path)?;
        file.write_all(&payload)?;
        file.close()?;
        remote.interrupt();
        remote.ensure_connected()?;
        let mut copy = Vec::new();
        remote.sftp.open(path)?.read_to_end(&mut copy)?;
        assert_eq!(copy.len(), payload.len());
        assert!(copy == payload);
        remote.sftp.unlink(path)?;
        let mut denied = profile.clone();
        denied.target.port = 2201;
        assert!(
            probe(&denied, &base)
                .unwrap_err()
                .to_string()
                .contains("第 2 跳")
        );
        let (_, pin) = pins
            .iter_mut()
            .find(|(name, _)| name.ends_with("[jump.internal]:2222"))
            .unwrap();
        *pin = "SHA256:changed".into();
        atomic_json(&base.join("known-hosts.json"), &pins)?;
        let err = probe(&profile, &base).unwrap_err().to_string();
        assert!(err.contains("第 2 跳") && err.contains("已变更"));
        fs::remove_dir_all(base)?;
        Ok(())
    }

    #[test]
    #[ignore = "requires project-local loopback SFTP fixture"]
    fn key_login_and_reconnect() -> Result<()> {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".work")
            .join(crate::editor::unique_id());
        fs::create_dir(&base)?;
        let mut profile = Profile::new(
            "密钥".into(),
            "127.0.0.1".into(),
            std::env::var("SFTPIER_FIXTURE_PORT")?.parse()?,
            "fixture".into(),
            "/".into(),
            crate::config::Login::Key(std::env::var("SFTPIER_FIXTURE_KEY")?.into()),
            None,
        )?;
        probe(&profile, &base)?;
        assert!(!base.join("known-hosts.json").exists());
        profile.path = "/missing-directory".into();
        assert!(
            probe(&profile, &base)
                .unwrap_err()
                .to_string()
                .contains("远程路径")
        );
        profile.path = "/".into();
        let mut remote = Remote::connect(&profile, &base)?;
        remote.interrupt();
        remote.ensure_connected()?;
        assert_eq!(remote.browse("/")?.path, "/");
        let fixture = PathBuf::from(std::env::var("SFTPIER_FIXTURE_KEY")?);
        for name in [
            "pkcs8.pem",
            "id_rsa",
            "id_ed25519",
            "id_ecdsa",
            "id_ecdsa384",
            "id_ecdsa521",
        ] {
            let path = base.join(format!("测试 密钥 {name}"));
            std::fs::copy(fixture.with_file_name(name), &path)?;
            profile.target.key_file = Some(path);
            probe(&profile, &base).map_err(|e| failure(format!("{name}: {e}")))?;
        }
        profile.target.key_file = Some(base.join("missing.pem"));
        assert!(Remote::connect(&profile, &base).is_err());
        fs::remove_dir_all(base)?;
        Ok(())
    }

    #[test]
    #[ignore = "requires project-local loopback SFTP fixture"]
    fn upload_collision_cancel_rename_overwrite_and_stale_approval() -> Result<()> {
        use std::io::{Read, Write};
        use transfer::CollisionChoice::*;
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".work")
            .join(crate::editor::unique_id());
        fs::create_dir(&base)?;
        let profile = Profile::new(
            "test".into(),
            "127.0.0.1".into(),
            std::env::var("SFTPIER_FIXTURE_PORT")?.parse()?,
            "fixture".into(),
            "/".into(),
            Zeroizing::new("loopback-fixture".into()),
            None,
        )?;
        let mut remote = Remote::connect(&profile, &base)?;
        let other = Remote::connect(&profile, &base)?;
        let target = join("/", &crate::editor::unique_id());
        let local = base.join("file");
        fs::write(&local, b"new")?;
        other.sftp.mkdir(Path::new(&target), 0o700)?;
        let original = join(&target, "file");
        let set = |bytes: &[u8]| -> Result<()> {
            let mut file = other.sftp.create(Path::new(&original))?;
            file.write_all(bytes)?;
            file.close()?;
            Ok(())
        };
        let read = |name| -> Result<Vec<u8>> {
            let mut data = Vec::new();
            other
                .sftp
                .open(Path::new(&join(&target, name)))?
                .read_to_end(&mut data)?;
            Ok(data)
        };
        set(b"old")?;
        let (tx, rx) = mpsc::channel();
        remote.events = Some(tx);
        let mut upload = |choice, concurrent: bool, cancel: bool| -> Result<usize> {
            let op = Transfer::Upload {
                paths: vec![local.clone()],
                target: target.clone(),
            };
            std::thread::scope(|scope| {
                let worker = scope.spawn(|| {
                    let stop = Stop::default();
                    transfer::run(&mut remote, op, &stop, |p| {
                        if cancel && p.count > 0 {
                            stop.cancel();
                        }
                    })
                });
                let Event::UploadConflict {
                    name,
                    overwrite,
                    reply,
                    ..
                } = rx.recv_timeout(Duration::from_secs(4))?
                else {
                    panic!("no prompt")
                };
                assert_eq!(name, "file");
                assert!(overwrite);
                if concurrent {
                    set(b"ext")?;
                }
                reply.send(choice).unwrap();
                worker.join().unwrap()
            })
        };
        assert!(
            upload(Cancel, false, false)
                .unwrap_err()
                .to_string()
                .contains("取消")
        );
        assert_eq!(upload(Rename("copy".into()), false, false)?, 1);
        assert_eq!(read("file")?, b"old");
        assert_eq!(read("copy")?, b"new");
        assert!(
            upload(Overwrite, true, false)
                .unwrap_err()
                .to_string()
                .contains("已变化")
        );
        assert!(
            upload(Overwrite, false, true)
                .unwrap_err()
                .to_string()
                .contains("取消")
        );
        assert_eq!(read("file")?, b"ext");
        assert_eq!(upload(Overwrite, false, false)?, 1);
        assert_eq!(read("file")?, b"new");
        assert_eq!(other.entries(&target)?.0.len(), 2);
        other.delete_tree(&target, 0)?;
        fs::remove_dir_all(base)?;
        Ok(())
    }

    #[test]
    #[ignore = "requires project-local loopback SFTP fixture"]
    fn password_login_browse_and_reject_changed_host_key() {
        let port = std::env::var("SFTPIER_FIXTURE_PORT")
            .unwrap()
            .parse()
            .unwrap();
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".work")
            .join(format!("hosts-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let profile = Profile::new(
            "测试".into(),
            "127.0.0.1".into(),
            port,
            "fixture".into(),
            "/".into(),
            Zeroizing::new("loopback-fixture".into()),
            None,
        )
        .unwrap();
        let mut remote = Remote::connect(&profile, &path).unwrap();
        remote.session.keepalive_send().unwrap();
        remote
            .session
            .disconnect(None, "test idle disconnect", None)
            .unwrap();
        remote.ensure_connected().unwrap();
        let dir = remote.browse("/").unwrap();
        assert_eq!(dir.path, "/");
        assert!(
            dir.entries
                .iter()
                .any(|entry| entry.dir() && entry.name == "项目")
        );
        assert!(
            dir.entries
                .iter()
                .any(|entry| entry.file() && entry.name == "README.txt")
        );
        let test_dir = format!("/mutation-{}", std::process::id());
        remote.sftp.mkdir(Path::new(&test_dir), 0o700).unwrap();
        let created = remote
            .mutate(&test_dir, Mutation::Create("新建.txt".into()))
            .unwrap();
        assert_eq!(created.0, "新建.txt");
        let other = Remote::connect(&profile, &path).unwrap();
        let writing = other
            .locks()
            .unwrap()
            .tree(&join(&test_dir, "新建.txt"))
            .lock()
            .unwrap();
        let folder = test_dir.trim_start_matches('/');
        for action in [
            Mutation::Rename {
                from: folder.into(),
                to: format!("{folder}-new"),
            },
            Mutation::Delete(vec![folder.into()]),
        ] {
            let error = remote.mutate("/", action).unwrap_err();
            assert!(error.to_string().contains("其他窗口"));
        }
        drop(writing);
        assert!(
            remote
                .mutate(&test_dir, Mutation::Create("新建.txt".into()))
                .is_err()
        );
        remote
            .sftp
            .mkdir(Path::new(&join(&test_dir, "旧目录")), 0o700)
            .unwrap();
        remote
            .mutate(
                &test_dir,
                Mutation::Rename {
                    from: "旧目录".into(),
                    to: "新目录".into(),
                },
            )
            .unwrap();
        assert!(
            remote
                .mutate(
                    &test_dir,
                    Mutation::Rename {
                        from: "新目录".into(),
                        to: "新建.txt".into()
                    }
                )
                .is_err()
        );
        let mut nested = remote
            .exclusive(&join(&test_dir, "新目录/child.txt"), 0o600)
            .unwrap();
        use std::io::{Read, Write};
        nested.write_all("内容".as_bytes()).unwrap();
        nested.close().unwrap();
        for name in ["新目录_copy", "新目录_copy_2"] {
            assert_eq!(
                remote
                    .mutate(&test_dir, Mutation::Copy("新目录".into()))
                    .unwrap()
                    .0,
                name
            );
            let mut output = String::new();
            let folder = join(&test_dir, name);
            let child = join(&folder, "child.txt");
            remote
                .sftp
                .open(Path::new(&child))
                .unwrap()
                .read_to_string(&mut output)
                .unwrap();
            assert_eq!(output, "内容");
            remote.sftp.unlink(Path::new(&child)).unwrap();
            remote.sftp.rmdir(Path::new(&folder)).unwrap();
            if name == "新目录_copy" {
                remote.sftp.mkdir(Path::new(&folder), 0o700).unwrap();
            }
        }
        assert_eq!(
            remote
                .mutate(&test_dir, Mutation::Copy("新建.txt".into()))
                .unwrap()
                .0,
            "新建_copy.txt"
        );
        assert!(
            remote
                .mutate(&test_dir, Mutation::Delete(vec!["..".into()]))
                .is_err()
        );
        remote
            .mutate(
                &test_dir,
                Mutation::Delete(
                    // A selected entry may already be gone when the worker reaches it.
                    [
                        "新建.txt",
                        "已被移走.txt",
                        "新建_copy.txt",
                        "新目录",
                        "新目录_copy",
                    ]
                    .into_iter()
                    .map(String::from)
                    .collect(),
                ),
            )
            .unwrap();
        assert!(remote.browse(&test_dir).unwrap().entries.is_empty());
        remote.sftp.rmdir(Path::new(&test_dir)).unwrap();
        let upload_name = format!("本地项目-{}", std::process::id());
        let separate_name = format!("single-{}.txt", std::process::id());
        let separate = path.join(&separate_name);
        fs::write(&separate, b"second file").unwrap();
        let remote_target = "/项目";
        let send = path.join(&upload_name);
        fs::create_dir(&send).unwrap();
        fs::write(send.join("upload.txt"), b"nested transfer").unwrap();
        let stop = Stop::default();
        let mut last = None;
        assert_eq!(
            transfer::run(
                &mut remote,
                Transfer::Upload {
                    paths: vec![send, separate],
                    target: remote_target.into()
                },
                &stop,
                |p| last = Some(p)
            )
            .unwrap(),
            3
        );
        assert_eq!(last.unwrap().bytes, 26);
        let save = path.join("download");
        fs::create_dir(&save).unwrap();
        let entries = remote
            .browse(remote_target)
            .unwrap()
            .entries
            .into_iter()
            .filter(|entry| {
                [upload_name.as_str(), separate_name.as_str()].contains(&entry.name.as_str())
            })
            .collect::<Vec<_>>();
        assert_eq!(
            transfer::run(
                &mut remote,
                Transfer::Download {
                    entries: entries.clone(),
                    source: remote_target.into(),
                    target: save.clone()
                },
                &stop,
                |_| {}
            )
            .unwrap(),
            3
        );
        assert_eq!(
            fs::read(save.join(&upload_name).join("upload.txt")).unwrap(),
            b"nested transfer"
        );
        assert_eq!(fs::read(save.join(&separate_name)).unwrap(), b"second file");
        assert!(
            transfer::run(
                &mut remote,
                Transfer::Download {
                    entries,
                    source: remote_target.into(),
                    target: save
                },
                &stop,
                |_| {}
            )
            .is_err()
        );
        remote
            .sftp
            .unlink(Path::new(&format!(
                "{remote_target}/{upload_name}/upload.txt"
            )))
            .unwrap();
        remote
            .sftp
            .rmdir(Path::new(&join(remote_target, &upload_name)))
            .unwrap();
        remote
            .sftp
            .unlink(Path::new(&join(remote_target, &separate_name)))
            .unwrap();
        let target = path.join("cancelled");
        fs::create_dir(&target).unwrap();
        let entries = remote
            .browse("/")
            .unwrap()
            .entries
            .into_iter()
            .filter(|entry| entry.name == "archive.bin")
            .collect();
        let cancel = Stop::default();
        let cancelled = transfer::run(
            &mut remote,
            Transfer::Download {
                entries,
                source: "/".into(),
                target: target.clone(),
            },
            &cancel,
            |progress| {
                if progress.bytes > 0 {
                    cancel.cancel();
                }
            },
        );
        assert!(cancelled.unwrap_err().to_string().contains("取消"));
        assert_eq!(fs::read_dir(target).unwrap().count(), 0);

        let invalid = Profile::new(
            "测试".into(),
            "127.0.0.1".into(),
            port,
            "fixture".into(),
            "/".into(),
            Zeroizing::new("wrong-fixture-password".into()),
            None,
        )
        .unwrap();
        assert!(
            Remote::connect(&invalid, &path)
                .err()
                .unwrap()
                .to_string()
                .contains("认证失败")
        );
        assert!(
            probe(&invalid, &path)
                .unwrap_err()
                .to_string()
                .contains("认证失败")
        );
        let known = path.join("known-hosts.json");
        let original = fs::read_to_string(&known).unwrap();
        assert!(original.contains("SHA256:"));
        fs::write(
            &known,
            format!("{{\"[127.0.0.1]:{port}\":\"SHA256:untrusted\"}}"),
        )
        .unwrap();
        assert!(
            Remote::connect(&profile, &path)
                .err()
                .unwrap()
                .to_string()
                .contains("已变更")
        );
        assert!(
            probe(&profile, &path)
                .unwrap_err()
                .to_string()
                .contains("已变更")
        );
        fs::remove_file(known).unwrap();
        fs::remove_dir_all(path).unwrap();
    }
}
