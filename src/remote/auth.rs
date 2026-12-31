//! Share dialing, ordered jump authentication and host verification between
//! browsing, probes, monitoring and the terminal.
use super::{HostPolicy, Result, failure, jump, key};
use crate::config::{Endpoint, Profile};
use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use ssh2::{HashType, Session};
use std::{
    net::{TcpStream, ToSocketAddrs},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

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
    policy.check(base, endpoint, fingerprint)?;
    Ok(())
}
