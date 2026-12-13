//! Run OpenSSH sftp on one server, pinning the other server's negotiated
//! public key. Only batch commands cross the client, never file contents.
use super::*;
use ssh2::ExtendedData;

fn command(peer: &Endpoint, pin: Option<&str>) -> Result<(String, String)> {
    let safe = |s: &str| {
        !s.is_empty()
            && !s.starts_with('-')
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
    };
    let host = if peer.host.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("[{}]", peer.host)
    } else if safe(&peer.host) {
        peer.host.clone()
    } else {
        return Err(failure("主机名需要本机中转。"));
    };
    if !safe(&peer.user) {
        return Err(failure("用户名需要本机中转。"));
    }
    let key = STANDARD.decode(&peer.key)?;
    let len = u32::from_be_bytes(
        key.get(..4)
            .ok_or_else(|| failure("密钥无效"))?
            .try_into()?,
    ) as usize;
    let algorithm = std::str::from_utf8(key.get(4..4 + len).ok_or_else(|| failure("密钥无效"))?)?;
    if !safe(algorithm) {
        return Err(failure("主机密钥格式不支持直传。"));
    }
    let entry = format!("sftpier-peer {algorithm} {}", STANDARD.encode(&key));
    let (sftp, trust) = match pin {
        Some(path) => {
            let path = path.trim_start_matches('/');
            if !path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/:._-".contains(&b))
            {
                return Err(failure("主机密钥路径需要本机中转。"));
            }
            ("sftp.exe", format!("-oUserKnownHostsFile={path}"))
        }
        None => (
            "sftp",
            format!("-oUserKnownHostsFile=none -o\"KnownHostsCommand=/bin/echo {entry}\""),
        ),
    };
    Ok((
        format!(
            "{sftp} -q -F none -b - -P {} -oBatchMode=yes -oConnectTimeout=5 \
         -oServerAliveInterval=10 -oServerAliveCountMax=2 -oPreferredAuthentications=publickey \
         -oStrictHostKeyChecking=yes -oHostKeyAlias=sftpier-peer -oUpdateHostKeys=no \
         -oGlobalKnownHostsFile=none {trust} {}@{host}",
            peer.port, peer.user,
        ),
        entry,
    ))
}

fn path(path: &str, platform: Platform, local: bool) -> Result<&str> {
    if !path.starts_with('/')
        || path.contains(['"', '\\', '*', '?', '[', ']', '{', '}'])
        || path.chars().any(char::is_control)
    {
        return Err(failure("路径需要本机中转。"));
    }
    if local && platform == Platform::Windows {
        if path.as_bytes().get(2) != Some(&b':') {
            return Err(failure("直传需要 Windows 盘符。"));
        }
        return Ok(&path[1..]);
    }
    Ok(path)
}

pub(super) fn copy(
    remote: &Remote,
    peer: &Endpoint,
    plan: &Plan,
    stage: &str,
    push: bool,
    link: &Link,
) -> Result<()> {
    let mut batch = String::new();
    // Batch mode emits no progress for a single file. Allow for slow links
    // and per-file round trips while bounding a hung exec channel.
    let mut budget = Duration::from_secs(120);
    for node in plan.nodes.iter().filter(|n| !n.dir) {
        check_stop(link.stop)?;
        budget = budget.saturating_add(Duration::from_secs(1 + node.size / 65536));
        let from = join(&plan.source, &node.path);
        let to = join(stage, &node.path);
        let from = path(&from, remote.platform, push)?;
        let to = path(&to, remote.platform, !push)?;
        let action = if push { "put" } else { "get" };
        batch.push_str(&format!("@{action} \"{from}\" \"{to}\"\n"));
    }
    if batch.is_empty() {
        return Ok(());
    }
    if remote.platform == Platform::Windows {
        // Windows OpenSSH cannot rely on a POSIX echo helper. Pin only the
        // peer's public key in a unique file for this one invocation.
        let home = remote.sftp.realpath(Path::new("."))?;
        let home = crate::remote::windows_path(home.to_str().unwrap_or_default());
        let pin = join(&home, &format!(".sftpier-{}.hosts", unique_id()));
        path(&pin, Platform::Windows, true)?;
        let (command, entry) = command(peer, Some(&pin))?;
        let mut file = remote.exclusive(&pin, 0o600)?;
        let result = (|| {
            writeln!(file, "{entry}")?;
            file.close()?;
            execute(remote, &command, &batch, link, budget)
        })();
        drop(file);
        remote.sftp.unlink(Path::new(&pin))?;
        return result;
    }
    let (command, _) = command(peer, None)?;
    execute(remote, &command, &batch, link, budget)
}

fn execute(
    remote: &Remote,
    command: &str,
    batch: &str,
    link: &Link,
    budget: Duration,
) -> Result<()> {
    let mut channel = remote.session.channel_session()?;
    channel.handle_extended_data(ExtendedData::Ignore)?;
    channel.exec(command)?;
    for chunk in batch.as_bytes().chunks(32768) {
        check_stop(link.stop)?;
        link.available()?;
        channel.write_all(chunk)?;
    }
    channel.send_eof()?;
    // A large file can keep sftp quiet for longer than the usual SSH timeout.
    remote.session.set_blocking(false);
    let result = (|| -> Result<()> {
        let start = Instant::now();
        let mut buffer = [0u8; 4096];
        loop {
            check_stop(link.stop)?;
            link.available()?;
            if start.elapsed() >= budget {
                return Err(failure("主机直传超时。"));
            }
            remote.session.keepalive_send()?;
            match channel.read(&mut buffer) {
                Ok(0) => return Ok(()),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(e.into()),
            }
        }
    })();
    remote.session.set_blocking(true);
    if let Err(e) = result {
        let _ = channel.close();
        return Err(e);
    }
    channel.wait_close()?;
    if channel.exit_status()? != 0 || channel.exit_signal()?.exit_signal.is_some() {
        return Err(failure("主机直传失败。"));
    }
    Ok(())
}
