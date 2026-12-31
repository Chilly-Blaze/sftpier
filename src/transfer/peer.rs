//! A drop joins two existing workers. Only the receiver publishes files.
use super::*;
use crate::{config::Platform, remote::require_leaf, storage::unique_id};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use ssh2::RenameFlags;
use std::{os::windows::io::AsRawHandle, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::ERROR_NO_DATA,
    System::Pipes::{PIPE_NOWAIT, PeekNamedPipe, SetNamedPipeHandleState},
};

mod direct;
mod packed;

#[derive(Clone, Serialize, Deserialize)]
struct Endpoint {
    host: String,
    port: u16,
    user: String,
    key: String,
}

impl Endpoint {
    fn from_remote(remote: &Remote) -> Result<Self> {
        let (key, _) = remote
            .session
            .host_key()
            .ok_or_else(|| failure("无法读取主机密钥。"))?;
        Ok(Self {
            host: remote.profile.target.host.trim_matches(['[', ']']).into(),
            port: remote.profile.target.port,
            user: remote.profile.target.user.clone(),
            key: STANDARD.encode(key),
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Node {
    path: String,
    size: u64,
    dir: bool,
    mode: Option<u32>,
    modified: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct Plan {
    origin: Endpoint,
    source: String,
    nodes: Vec<Node>,
    #[serde(default)]
    pack_details: bool,
}

impl Plan {
    fn scan(
        &mut self,
        remote: &Remote,
        path: String,
        depth: usize,
        link: &Link,
        listed: Option<FileStat>,
    ) -> Result<()> {
        check_depth(link.stop, depth)?;
        link.available()?;
        let from = join(&self.source, &path);
        // READDIR normally includes the same attributes as LSTAT. Recheck
        // directories before descending and incomplete file records individually.
        let stat = match listed {
            Some(s) if s.is_file() && s.size.is_some() && s.mtime.is_some() => s,
            _ => remote.sftp.lstat(Path::new(&from))?,
        };
        let dir = stat.is_dir();
        if !dir && !stat.is_file() {
            return Err(failure(format!("无法传输链接或特殊文件：{path}")));
        }
        self.nodes.push(Node {
            path: path.clone(),
            size: if dir {
                0
            } else {
                stat.size.ok_or_else(|| failure("无法读取文件大小。"))?
            },
            dir,
            mode: stat.perm.map(|m| m & 0o777),
            modified: stat.mtime,
        });
        if dir {
            let (entries, skipped) = remote.entries(&from)?;
            if skipped != 0 {
                return Err(failure("目录包含无法传输的文件名。"));
            }
            for entry in entries {
                self.scan(
                    remote,
                    join(&path, &entry.name),
                    depth + 1,
                    link,
                    Some(entry.stat),
                )?;
            }
        }
        Ok(())
    }

    fn roots(&self) -> impl Iterator<Item = &Node> {
        self.nodes.iter().filter(|n| !n.path.contains('/'))
    }

    fn start(&self, progress: &mut Progress, label: &str) {
        progress.item = label.into();
        progress.total = self
            .nodes
            .iter()
            .map(|n| n.size)
            .fold(0, u64::saturating_add);
        progress.count = self.nodes.len();
    }
}

#[derive(Serialize, Deserialize)]
enum Request {
    Push(Endpoint, String),
    PackV2,
    Pack,
    AbortPack,
    Relay,
    Finish(Route),
}

// A control frame is followed by raw file bytes only after both workers agree
// to relay. Polling reads also notice cancellation while the other host works.
struct Link<'a> {
    pipe: File,
    stop: &'a Stop,
}

impl<'a> Link<'a> {
    fn new(pipe: File, stop: &'a Stop) -> Result<Self> {
        if unsafe {
            SetNamedPipeHandleState(pipe.as_raw_handle(), &PIPE_NOWAIT, null_mut(), null_mut())
        } == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        Ok(Self { pipe, stop })
    }

    fn available(&self) -> io::Result<u32> {
        let mut n = 0;
        if unsafe {
            PeekNamedPipe(
                self.pipe.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut n,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::other("另一窗口已中止传输。"));
        }
        Ok(n)
    }

    fn frame(&mut self, message: &impl Serialize) -> Result<()> {
        let bytes = serde_json::to_vec(message)?;
        self.write_all(&u32::try_from(bytes.len())?.to_le_bytes())?;
        self.write_all(&bytes)?;
        Ok(())
    }

    fn read<T: DeserializeOwned>(&mut self) -> Result<T> {
        let mut len = [0; 4];
        self.read_exact(&mut len)?;
        read_frame(self, len, 128 * 1024 * 1024)
    }
}

fn read_frame<T: DeserializeOwned>(input: &mut impl Read, len: [u8; 4], max: usize) -> Result<T> {
    let len = u32::from_le_bytes(len) as usize;
    if len > max {
        return Err(failure("跨窗口消息过大。"));
    }
    let mut bytes = vec![0; len];
    input.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

impl Write for Link<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        let start = Instant::now();
        loop {
            self.check_wait(start)?;
            // The reverse pipe has a 4 KiB quota. A write larger than the
            // currently available quota may keep returning zero in NOWAIT.
            match self.pipe.write(&bytes[..bytes.len().min(4096)]) {
                Ok(0) => {
                    self.available()?;
                }
                Ok(n) => return Ok(n),
                Err(e) if e.raw_os_error() == Some(ERROR_NO_DATA as i32) => {
                    self.available()?;
                }
                Err(_) => return Err(io::Error::other("另一窗口已中止传输。")),
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Read for Link<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let start = Instant::now();
        loop {
            self.check_wait(start)?;
            let available = self.available()? as usize;
            if available > 0 {
                let len = available.min(buf.len());
                return self
                    .pipe
                    .read(&mut buf[..len])
                    .map_err(|_| io::Error::other("另一窗口已中止传输。"));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Link<'_> {
    fn check_wait(&self, start: Instant) -> io::Result<()> {
        if self.stop.cancelled() {
            return Err(io::Error::other("传输已取消。"));
        }
        if start.elapsed() >= exec::IDLE_LIMIT + Duration::from_secs(5) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "跨窗口传输长时间无进展。",
            ));
        }
        Ok(())
    }
}

#[test]
fn pipe_backpressure_can_be_cancelled() -> Result<()> {
    let (tx, rx) = crate::drop_target::test_pipe();
    let stop = Stop::default();
    let cancelled = std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            Link::new(tx, &stop)?
                .write_all(&vec![0; 1024 * 1024])
                .map_err(Into::into)
        });
        std::thread::sleep(Duration::from_millis(100));
        stop.cancel();
        let result: Result<()> = writer.join().unwrap();
        result
    });
    drop(rx);
    assert!(cancelled.unwrap_err().to_string().contains("已取消"));
    Ok(())
}

pub(super) fn send(
    remote: &mut Remote,
    pipe: File,
    source: String,
    names: Vec<String>,
    stop: &Stop,
    mut progress: Progress,
    report: &mut impl FnMut(Progress),
) -> Result<usize> {
    let mut link = Link::new(pipe, stop)?;
    let mut plan = Plan {
        origin: Endpoint::from_remote(remote)?,
        source,
        nodes: Vec::new(),
        pack_details: true,
    };
    let mut locks = remote.locks()?;
    for name in &names {
        require_leaf(name)?;
        locks.tree(&join(&plan.source, name));
    }
    let _lock = locks.lock()?;
    for name in names {
        plan.scan(remote, name, 0, &link, None)?;
    }
    link.frame(&plan)?;
    plan.start(&mut progress, "正在尝试主机直传…");
    report(progress.clone());
    loop {
        match link.read::<Request>()? {
            Request::Push(destination, stage) => {
                let sent = direct::copy(remote, &destination, &plan, &stage, true, &link);
                check_stop(stop)?;
                if remote.interrupted() {
                    sent?;
                    return Err(failure("源端直传连接已中断。"));
                }
                link.frame(&sent.is_ok())?;
            }
            request @ (Request::Pack | Request::PackV2) => {
                packed::send(
                    remote,
                    &plan,
                    &mut link,
                    &mut progress,
                    report,
                    matches!(request, Request::PackV2),
                )?;
            }
            // A failed unpack can signal abort just after the last block was sent.
            Request::AbortPack => {}
            Request::Relay => {
                remote.ensure_connected_if(|| check_stop(stop))?;
                stop.bind(remote)?;
                relay(&plan, &mut progress, report, |node, advance| {
                    let from = join(&plan.source, &node.path);
                    let stat = remote.sftp.lstat(Path::new(&from))?;
                    if !stat.is_file()
                        || stat.size != Some(node.size)
                        || stat.mtime != node.modified
                    {
                        return Err(failure(format!("源文件已变化：{from}")));
                    }
                    let input = remote.sftp.open(Path::new(&from))?;
                    stream(&mut input.take(node.size), &mut link, stop, advance)
                })?;
                link.frame(&true)?;
            }
            Request::Finish(route) => {
                progress.route = Some(route.label());
                progress.item = "正在刷新目录…".into();
                progress.done = progress.count;
                progress.bytes = progress.total;
                report(progress);
                return Ok(plan.nodes.len());
            }
        }
    }
}

fn relay(
    plan: &Plan,
    progress: &mut Progress,
    report: &mut impl FnMut(Progress),
    mut copy: impl FnMut(&Node, &mut dyn FnMut(u64)) -> Result<()>,
) -> Result<()> {
    progress.bytes = 0;
    progress.done = 0;
    let mut last = Instant::now() - Duration::from_secs(1);
    for node in &plan.nodes {
        progress.item = format!("本机中转 · {}", node.path);
        let before = progress.bytes;
        if !node.dir {
            copy(node, &mut |n| update(n, progress, &mut last, report))?;
        }
        if progress.bytes - before != node.size {
            return Err(failure(format!("文件长度不符：{}", node.path)));
        }
        progress.done += 1;
    }
    report(progress.clone());
    Ok(())
}

pub(super) fn receive(
    remote: &mut Remote,
    pipe: File,
    target: String,
    stop: &Stop,
    mut progress: Progress,
    report: &mut impl FnMut(Progress),
) -> Result<usize> {
    let mut link = Link::new(pipe, stop)?;
    let plan: Plan = link.read()?;
    let mut windows_names = std::collections::BTreeSet::new();
    for node in &plan.nodes {
        if remote.platform == Platform::Windows && !windows_names.insert(node.path.to_lowercase()) {
            return Err(failure(format!("Windows 目标存在重名：{}", node.path)));
        }
        for part in node.path.split('/') {
            require_leaf(part)?;
            if remote.platform == Platform::Windows {
                local_child(Path::new(""), part)?;
            }
        }
    }
    let mut locks = remote.locks()?;
    for root in plan.roots() {
        locks.tree(&join(&target, &root.path));
    }
    let _lock = locks.lock()?;
    for root in plan.roots() {
        if remote.exists(&join(&target, &root.path))? {
            return Err(failure(format!("目标已存在：{}", root.path)));
        }
    }
    let endpoint = Endpoint::from_remote(remote)?;
    plan.start(&mut progress, "正在尝试主机直传…");
    report(progress.clone());
    let mut pack_failure = None;
    for route in [Route::Pull, Route::Push, Route::Packed, Route::Relay] {
        check_stop(stop)?;
        if matches!(route, Route::Packed) && !packed::eligible(&plan) {
            continue;
        }
        let stage = join(&target, &format!(".sftpier-{}.partial", unique_id()));
        let _stage_lock = remote.locks()?.tree(&stage).lock()?;
        remote.sftp.mkdir(Path::new(&stage), 0o700)?;
        let mut publishing = false;
        let mut push_pending = false;
        let mut pack_pending = false;
        let result = (|| {
            for node in plan
                .nodes
                .iter()
                .filter(|n| n.dir && !matches!(route, Route::Packed))
            {
                check_stop(stop)?;
                remote
                    .sftp
                    .mkdir(Path::new(&join(&stage, &node.path)), 0o700)?;
            }
            let copied = match route {
                Route::Pull => {
                    direct::copy(remote, &plan.origin, &plan, &stage, false, &link).is_ok()
                }
                Route::Push => {
                    push_pending = true;
                    link.frame(&Request::Push(endpoint.clone(), stage.clone()))?;
                    let sent = link.read::<bool>()?;
                    push_pending = false;
                    sent
                }
                Route::Packed => {
                    pack_pending = true;
                    let packed =
                        packed::receive(remote, &plan, &stage, &mut link, &mut progress, report)?;
                    pack_pending = false;
                    if let Some(error) = packed {
                        return Err(failure(error));
                    }
                    if !packed::verify(remote, &plan, &stage, stop)? {
                        return Err(failure("解包后的文件与传输清单不符。"));
                    }
                    true
                }
                Route::Relay => {
                    link.frame(&Request::Relay)?;
                    relay(&plan, &mut progress, report, |node, advance| {
                        let dest = join(&stage, &node.path);
                        let mut output = remote.exclusive(&dest, 0o600)?;
                        stream(
                            &mut Read::by_ref(&mut link).take(node.size),
                            &mut output,
                            stop,
                            advance,
                        )?;
                        output.close()?;
                        Ok(())
                    })?;
                    link.read::<bool>()?
                }
            };
            check_stop(stop)?;
            if !copied {
                return Ok(false);
            }
            if !matches!(route, Route::Packed) {
                for node in plan.nodes.iter().rev() {
                    check_stop(stop)?;
                    let dest = join(&stage, &node.path);
                    let path = Path::new(&dest);
                    let stat = match remote.sftp.lstat(path) {
                        Ok(stat) => stat,
                        Err(_) if !matches!(route, Route::Relay) => return Ok(false),
                        Err(e) => return Err(e.into()),
                    };
                    if !(node.dir && stat.is_dir()
                        || !node.dir && stat.is_file() && stat.size == Some(node.size))
                    {
                        if !matches!(route, Route::Relay) {
                            return Ok(false);
                        }
                        return Err(failure(format!("目标文件校验失败：{}", node.path)));
                    }
                    node.restore(remote, path)?;
                }
            }
            check_stop(stop)?;
            link.available()?;
            publishing = true;
            publish(remote, &plan, &stage, &target)?;
            Ok(true)
        })();
        if matches!(result, Ok(true)) {
            let _ = remote.sftp.rmdir(Path::new(&stage));
            progress.route = Some(route.label());
            progress.item = "正在刷新目录…".into();
            let _ = link.frame(&Request::Finish(route));
            progress.bytes = progress.total;
            progress.done = progress.count;
            report(progress);
            return Ok(plan.nodes.len());
        }
        let cause = match result {
            Err(e) => e,
            _ => failure("主机直传不可用。"),
        };
        // A publish failure may already have rolled back some top-level names.
        // Only a failed pack/copy/verify is eligible for fallback.
        if push_pending {
            return Err(archive::leftover(
                cause.as_ref(),
                &stage,
                "源端直传退出状态未确认",
            ));
        }
        archive::clean_remote(remote, &stage, stop, cause.as_ref(), &mut progress, report)?;
        check_stop(stop)?;
        if publishing || pack_pending {
            return Err(cause);
        }
        match route {
            Route::Packed => {
                archive::fallback(&mut progress, report, cause.as_ref());
                pack_failure = Some(cause);
            }
            Route::Relay => {
                return Err(match pack_failure {
                    Some(first) => failure(format!("打包失败：{first}\nSFTP 中转失败：{cause}")),
                    None => cause,
                });
            }
            _ => {}
        }
    }
    Err(failure("跨窗口传输失败。"))
}

#[derive(Serialize, Deserialize)]
enum Route {
    Pull,
    Push,
    Packed,
    Relay,
}

impl Node {
    fn restore(&self, remote: &Remote, path: &Path) -> Result<()> {
        remote.sftp.setstat(
            path,
            FileStat {
                size: None,
                uid: None,
                gid: None,
                perm: self.mode,
                atime: self.modified,
                mtime: self.modified,
            },
        )?;
        Ok(())
    }
}

impl Route {
    fn label(&self) -> &'static str {
        match self {
            Self::Packed => "打包中转 · ",
            Self::Relay => "本机中转 · ",
            Self::Pull | Self::Push => "主机直传 · ",
        }
    }
}

fn publish(remote: &Remote, plan: &Plan, stage: &str, target: &str) -> Result<()> {
    let rename = |from: &str, to: &str| -> Result<()> {
        if remote.exists(to)? {
            return Err(failure(format!("目标已存在：{to}")));
        }
        remote
            .sftp
            .rename(Path::new(from), Path::new(to), Some(RenameFlags::empty()))?;
        Ok(())
    };
    let mut published: Vec<(String, String)> = Vec::new();
    for root in plan.roots() {
        let from = join(stage, &root.path);
        let to = join(target, &root.path);
        if let Err(e) = rename(&from, &to) {
            for (old, new) in published.into_iter().rev() {
                if rename(&new, &old).is_err() {
                    return Err(failure(format!("{e} · 部分项目已传输，请检查目标目录。")));
                }
            }
            return Err(e);
        }
        published.push((from, to));
    }
    Ok(())
}

#[test]
#[ignore = "requires project-local loopback SFTP fixture"]
fn relay_preserves_mixed_selection_and_rolls_back_cancellation() -> Result<()> {
    check_relay(0)?;
    check_relay(archive::MIN_FILES - 2)
}

#[cfg(test)]
fn check_relay(extra: usize) -> Result<()> {
    let packed = extra > 0 && std::env::var("SFTPIER_FIXTURE_TAR").as_deref() == Ok("ok");
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(".work")
        .join(unique_id());
    fs::create_dir(&base)?;
    let profile = crate::config::Profile::new(
        "peer".into(),
        "127.0.0.1".into(),
        std::env::var("SFTPIER_FIXTURE_PORT")?.parse()?,
        "fixture".into(),
        "/".into(),
        zeroize::Zeroizing::new("loopback-fixture".into()),
        None,
    )?;
    let mut reader = Remote::connect(&profile, &base)?;
    let mut writer = Remote::connect(&profile, &base)?;
    let source = join("/", &unique_id());
    let target = join("/", &unique_id());
    for path in [
        &source,
        &target,
        &join(&source, "项目"),
        &join(&source, "项目/空"),
    ] {
        reader.sftp.mkdir(Path::new(path), 0o700)?;
    }
    let data = vec![0x5a; 512 * 1024];
    for name in ["项目/nested", "file.bin"] {
        let mut input = reader.exclusive(&join(&source, name), 0o600)?;
        input.write_all(&data)?;
        input.close()?;
    }
    for i in 0..extra {
        let mut input = reader.exclusive(&join(&source, &format!("项目/{i}")), 0o600)?;
        input.write_all(&vec![i as u8; i * 511])?;
        input.close()?;
    }
    for attempt in 0..3 {
        let (tx, rx) = crate::drop_target::test_pipe();
        let send = Transfer::Send {
            pipe: tx,
            source: source.clone(),
            names: vec!["项目".into(), "file.bin".into()],
        };
        let receive = Transfer::Receive {
            pipe: rx,
            target: target.clone(),
        };
        let stop = Stop::default();
        let mut route = None;
        let (sent, received) = std::thread::scope(|scope| {
            let worker = scope.spawn(|| run(&mut reader, send, &Stop::default(), |_| {}));
            let received = run(&mut writer, receive, &stop, |p| {
                route = p.route;
                if attempt == 0 && p.bytes > 0 {
                    stop.cancel();
                }
            });
            (worker.join().unwrap(), received)
        });
        match attempt {
            0 => {
                assert!(received.unwrap_err().to_string().contains("已取消"));
                assert!(writer.entries(&target)?.0.is_empty());
            }
            1 => {
                assert_eq!(received?, 4 + extra);
                assert_eq!(sent?, 4 + extra);
                let expected = if packed { Route::Packed } else { Route::Relay };
                assert_eq!(route, Some(expected.label()));
                assert_eq!(writer.entries(&target)?.0.len(), 2);
            }
            _ => assert!(received.unwrap_err().to_string().contains("已存在")),
        }
    }
    assert!(writer.exists(&join(&target, "项目/空"))?);
    for i in 0..extra {
        let path = join(&target, &format!("项目/{i}"));
        let mut content = Vec::new();
        writer
            .sftp
            .open(Path::new(&path))?
            .read_to_end(&mut content)?;
        assert_eq!(content, vec![i as u8; i * 511]);
    }
    for name in ["项目/nested", "file.bin"] {
        let mut content = Vec::new();
        writer
            .sftp
            .open(Path::new(&join(&target, name)))?
            .read_to_end(&mut content)?;
        assert_eq!(content, data);
    }
    writer.delete_tree(&target, 0)?;
    reader.delete_tree(&source, 0)?;
    fs::remove_dir_all(base)?;
    Ok(())
}
