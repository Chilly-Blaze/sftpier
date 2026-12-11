use crate::config::{Profile, atomic_json};
use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use ssh2::{ErrorCode, FileStat, HashType, Session, Sftp};
use std::{
    collections::BTreeMap,
    error::Error,
    fs,
    io,
    net::{TcpStream, ToSocketAddrs},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

pub type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub stat: FileStat,
}

impl Entry {
    pub fn dir(&self) -> bool { self.stat.is_dir() }
    pub fn file(&self) -> bool { self.stat.is_file() }
}

#[derive(Debug)]
pub struct Directory {
    pub path: String,
    pub entries: Vec<Entry>,
    pub skipped: usize,
}

pub fn join(parent: &str, name: &str) -> String {
    format!("{}/{name}", parent.trim_end_matches('/'))
}

pub fn parent(path: &str) -> &str {
    let prefix = path.trim_end_matches('/').rsplit_once('/').map(|(prefix, _)| prefix);
    prefix.filter(|s| !s.is_empty()).unwrap_or("/")
}

pub fn valid_leaf(name: &str) -> bool {
    !name.is_empty() && !matches!(name, "." | "..") && !name.contains(['/', '\\', '\0'])
}

pub fn failure(message: impl Into<String>) -> Box<dyn Error + Send + Sync> {
    io::Error::other(message.into()).into()
}

struct Remote {
    sftp: Sftp,
    _session: Session,
}

impl Remote {
    fn connect(profile: &Profile, base: &Path) -> Result<Self> {
        let stream = dial(profile)?;
        let mut session = Session::new()?;
        session.set_tcp_stream(stream);
        session.set_timeout(12_000);
        session.handshake().map_err(|e| failure(format!("SSH 握手失败：{e}")))?;
        verify_host(&session, profile, base)?;
        let password = profile.password().map_err(|e| failure(format!("无法解密保存的密码：{e}")))?;
        session.userauth_password(&profile.user, &password)
            .map_err(|e| failure(format!("SSH 认证失败，请编辑连接后重试。{e}")))?;
        drop(password);
        let sftp = session.sftp().map_err(|e| failure(format!("无法启动 SFTP：{e}")))?;
        Ok(Self { sftp, _session: session })
    }

    fn browse(&self, path: &str) -> Result<Directory> {
        let resolved = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.sftp.realpath(Path::new(path))))
            .map_err(|_| failure("服务器返回的远程路径无法以 UTF-8 表示。"))??;
        let path = resolved.to_str().filter(|s| s.starts_with('/') && !s.contains(['\\', '\0']))
            .ok_or_else(|| failure("服务器返回了无效的绝对路径。"))?;
        let path = match path.trim_end_matches('/') {
            "" => "/".to_owned(),
            trimmed => trimmed.to_owned(),
        };
        let (entries, skipped) = self.entries(&path)?;
        Ok(Directory { path, entries, skipped })
    }

    fn entries(&self, path: &str) -> Result<(Vec<Entry>, usize)> {
        let mut handle = self.sftp.opendir(Path::new(path))?;
        let mut entries = Vec::new();
        let mut skipped = 0;
        loop {
            // ssh2 consumes an entry before converting its bytes to a Windows PathBuf.
            // A non-UTF-8 name may panic during conversion. Continue with the next entry.
            let item = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle.readdir()));
            let (name, stat) = match item {
                Ok(Ok(item)) => item,
                Ok(Err(e)) if e.code() == ErrorCode::Session(-16) && e.message() == "no more files" => break,
                Ok(Err(e)) => return Err(e.into()),
                Err(_) => { skipped += 1; continue; }
            };
            let name = name.to_str().unwrap_or_default();
            if matches!(name, "." | "..") { continue; }
            if !valid_leaf(name) { skipped += 1; continue; }
            entries.push(Entry { name: name.to_owned(), stat });
        }
        entries.sort_by(|a, b| b.dir().cmp(&a.dir()).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name)));
        Ok((entries, skipped))
    }
}

fn dial(profile: &Profile) -> Result<TcpStream> {
    let (tx, rx) = mpsc::sync_channel(1);
    let host = profile.host.trim_start_matches('[').trim_end_matches(']').to_owned();
    let port = profile.port;
    let start = Instant::now();
    thread::spawn(move || {
        let result = (host.as_str(), port).to_socket_addrs().map(|addrs| addrs.collect::<Vec<_>>());
        let _ = tx.send(result);
    });
    let addresses = rx.recv_timeout(CONNECT_TIMEOUT).map_err(|_| failure("主机名解析超时。"))?
        .map_err(|e| failure(format!("无法解析主机名：{e}")))?;
    let mut last = None;
    for address in addresses {
        let remaining = CONNECT_TIMEOUT.saturating_sub(start.elapsed());
        if remaining.is_zero() { break; }
        match TcpStream::connect_timeout(&address, remaining.min(Duration::from_secs(3))) {
            Ok(stream) => return Ok(stream),
            Err(e) => last = Some(e),
        }
    }
    Err(failure(last.map(|e| format!("无法连接服务器：{e}")).unwrap_or_else(|| "连接超时。".into())))
}

fn verify_host(session: &Session, profile: &Profile, base: &Path) -> Result<()> {
    let hash = session.host_key_hash(HashType::Sha256).ok_or_else(|| failure("服务器未提供可校验的主机密钥。"))?;
    let fingerprint = format!("SHA256:{}", STANDARD_NO_PAD.encode(hash));
    let path = base.join("known-hosts.json");
    let mut hosts: BTreeMap<String, String> = match fs::read(&path) {
        Ok(data) => serde_json::from_slice(&data)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
        Err(e) => return Err(e.into()),
    };
    let endpoint = format!("[{}]:{}", profile.host.trim_matches(['[', ']']).to_lowercase(), profile.port);
    match hosts.get(&endpoint) {
        Some(expected) if expected != &fingerprint => Err(failure(format!(
            "服务器主机密钥已变更。连接已中止。\n{endpoint}\n已保存 {expected}\n当前 {fingerprint}"
        ))),
        Some(_) => Ok(()),
        None => {
            hosts.insert(endpoint, fingerprint);
            atomic_json(&path, &hosts)?;
            Ok(())
        }
    }
}

pub enum Command {
    Browse(String),
}

pub enum Event {
    Ready(Directory),
    Browsed(Directory),
    Failed(String),
}

pub struct Worker {
    pub commands: Sender<Command>,
    pub events: Receiver<Event>,
}

impl Worker {
    pub fn connect(profile: Profile, base: PathBuf) -> Self {
        let (commands, inbox) = mpsc::channel();
        let (outbox, events) = mpsc::channel();
        thread::spawn(move || {
            let connected = Remote::connect(&profile, &base).and_then(|remote| {
                let directory = remote.browse(&profile.path)
                    .map_err(|e| failure(format!("无法打开默认路径 {}：{e}", profile.path)))?;
                Ok((remote, directory))
            });
            let (remote, directory) = match connected {
                Ok(ready) => ready,
                Err(e) => { let _ = outbox.send(Event::Failed(e.to_string())); return; }
            };
            if outbox.send(Event::Ready(directory)).is_err() { return; }
            while let Ok(Command::Browse(path)) = inbox.recv() {
                let event = match remote.browse(&path) {
                    Ok(dir) => Event::Browsed(dir),
                    Err(e) => Event::Failed(format!("无法打开 {path}：{e}")),
                };
                if outbox.send(event).is_err() { return; }
            }
        });
        Self { commands, events }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroize::Zeroizing;

    #[test]
    fn posix_paths_and_leaf_validation() {
        assert_eq!(join("/", "示例"), "/示例");
        assert_eq!(join("/srv/a", "x"), "/srv/a/x");
        assert_eq!(parent("/srv/a"), "/srv");
        assert_eq!(parent("/srv"), "/");
        assert_eq!(parent("/"), "/");
        assert!(valid_leaf("实验 : 1"));
        for name in ["", ".", "..", "a/b", "a\\b", "a\0b"] { assert!(!valid_leaf(name)); }
    }

    #[test]
    #[ignore = "requires project-local loopback SFTP fixture"]
    fn password_login_browse_and_reject_changed_host_key() {
        let port = std::env::var("SFTPIER_FIXTURE_PORT").unwrap().parse().unwrap();
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".work")
            .join(format!("hosts-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let profile = Profile::new("测试".into(), "127.0.0.1".into(), port, "fixture".into(), "/".into(),
            Zeroizing::new("loopback-fixture".into()), None).unwrap();
        let remote = Remote::connect(&profile, &path).unwrap();
        let dir = remote.browse("/").unwrap();
        assert_eq!(dir.path, "/");
        assert!(dir.entries.iter().any(|entry| entry.dir() && entry.name == "项目"));
        assert!(dir.entries.iter().any(|entry| entry.file() && entry.name == "README.txt"));
        let known = path.join("known-hosts.json");
        let original = fs::read_to_string(&known).unwrap();
        assert!(original.contains("SHA256:"));
        fs::write(&known, format!("{{\"[127.0.0.1]:{port}\":\"SHA256:untrusted\"}}")).unwrap();
        assert!(Remote::connect(&profile, &path).err().unwrap().to_string().contains("已变更"));
        fs::remove_file(known).unwrap();
        fs::remove_dir(path).unwrap();
    }
}
