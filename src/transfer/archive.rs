//! Stream the common USTAR subset directly over an SSH exec channel. Unsupported
//! records (links, extensions, oversized names) return to the regular SFTP plan.
use super::*;
use crate::{config::Platform, editor::unique_id, remote::parent};
use ssh2::{Channel, ExtendedData, RenameFlags};
use std::{
    collections::BTreeMap,
    io::{BufReader, BufWriter},
};

pub(super) const MIN_FILES: usize = 32;
pub(super) const BLOCK: usize = 512;

pub(super) fn try_stream(
    remote: &mut Remote,
    plan: &[Item],
    stop: &Stop,
    progress: &mut Progress,
    report: &mut impl FnMut(Progress),
) -> Result<bool> {
    if !plan[0].dir() || plan.iter().filter(|i| !i.dir()).take(MIN_FILES).count() < MIN_FILES {
        return Ok(false);
    }
    let before = progress.clone();
    progress.item = format!("打包传输 · {}", plan[0].name());
    report(progress.clone());
    let mut last = Instant::now() - Duration::from_secs(1);
    let mut advance = |bytes| update(bytes, progress, &mut last, report);
    let stage = format!(".sftpier-{}.partial", unique_id());
    let result = match &plan[0] {
        Item::Upload { remote: dest, .. } => {
            if remote.exists(dest)? {
                return Err(failure(format!("目标已存在：{dest}")));
            }
            let stage = join(parent(dest, remote.platform), &stage);
            if remote.sftp.mkdir(Path::new(&stage), 0o700).is_err() {
                remote.ensure_connected()?;
                return Ok(false);
            }
            let sent = upload(remote, plan, &stage, stop, &mut advance);
            if sent.is_err() {
                remote.ensure_connected()?;
                remote.delete_tree(&stage, 0)?;
            } else {
                // After publication a failed cleanup must never cause a second upload.
                let _ = remote.sftp.rmdir(Path::new(&stage));
            }
            sent
        }
        Item::Download { local, .. } => {
            let stage = local.with_file_name(stage);
            fs::create_dir(&stage)?;
            let received = download(remote, plan, &stage, stop, &mut advance);
            remove_staging(&stage);
            if stage.try_exists()? {
                return Err(failure(format!("无法清理暂存目录：{}", stage.display())));
            }
            received
        }
    };
    if let Err(_error) = result {
        #[cfg(test)]
        eprintln!("tar fallback: {_error}");
        check_stop(stop)?;
        remote.ensure_connected()?;
        *progress = before;
        progress.item = "切换到 SFTP 传输…".into();
        report(progress.clone());
        return Ok(false);
    }
    progress.done += plan.len();
    report(progress.clone());
    Ok(true)
}

fn quoted(platform: Platform, path: &str) -> Result<String> {
    match platform {
        Platform::Linux => Ok(format!("'{}'", path.replace('\'', "'\\''"))),
        Platform::Windows => {
            // Windows OpenSSH can use either cmd.exe or PowerShell as its shell.
            let path = path.strip_prefix('/').unwrap_or(path);
            if path.is_empty()
                || !path
                    .chars()
                    .all(|c| c.is_alphanumeric() || "-_. :/".contains(c))
            {
                return Err(failure("路径需要 SFTP 传输。"));
            }
            Ok(format!("\"{path}\""))
        }
    }
}

pub(super) fn pack(
    remote: &Remote,
    directory: &str,
    names: impl Iterator<Item = impl AsRef<str>>,
) -> Result<Channel> {
    let mut args = format!(
        "--format=ustar -cf - -C {} --",
        quoted(remote.platform, directory)?
    );
    for name in names {
        args.push(' ');
        args.push_str(&quoted(remote.platform, name.as_ref())?);
        if args.len() > 8000 {
            return Err(failure("打包命令过长。"));
        }
    }
    exec(remote, &args)
}

pub(super) fn unpack(remote: &Remote, stage: &str) -> Result<Channel> {
    exec(
        remote,
        &format!("-xf - -C {}", quoted(remote.platform, stage)?),
    )
}

fn exec(remote: &Remote, args: &str) -> Result<Channel> {
    let mut channel = remote.session.channel_session()?;
    channel.handle_extended_data(ExtendedData::Ignore)?;
    let tar = if remote.platform == Platform::Windows {
        "tar.exe"
    } else {
        "tar"
    };
    channel.exec(&format!("{tar} {args}"))?;
    Ok(channel)
}

pub(super) fn finish(mut channel: Channel) -> Result<()> {
    // Accept only the zero padding at the end of a tar record.
    let mut tail = Vec::new();
    Read::by_ref(&mut channel)
        .take(65537)
        .read_to_end(&mut tail)?;
    if tail.len() > 65536 || tail.iter().any(|b| *b != 0) {
        return Err(failure("打包流尾部异常。"));
    }
    channel.wait_close()?;
    if channel.exit_status()? != 0 || channel.exit_signal()?.exit_signal.is_some() {
        return Err(failure("远端 tar 执行失败。"));
    }
    Ok(())
}

fn upload(
    remote: &Remote,
    plan: &[Item],
    stage: &str,
    stop: &Stop,
    advance: &mut impl FnMut(u64),
) -> Result<()> {
    let Item::Upload { remote: dest, .. } = &plan[0] else {
        unreachable!()
    };
    let base = dest.rfind('/').unwrap() + 1;
    let mut channel = unpack(remote, stage)?;
    {
        let mut writer = BufWriter::with_capacity(128 * 1024, &mut channel);
        let mut buffer = vec![0; 128 * 1024];
        for item in plan {
            check_stop(stop)?;
            let Item::Upload {
                local,
                remote: path,
                meta,
            } = item
            else {
                unreachable!()
            };
            let size = item.size();
            writer.write_all(&header(
                &path[base..],
                meta.is_dir(),
                size,
                mode(meta),
                timestamp(meta.modified()).unwrap_or_default(),
            )?)?;
            if !meta.is_dir() {
                let mut file = File::open(local)?;
                copy_exact(&mut file, &mut writer, size, &mut buffer, stop, advance)?;
                if file.read(&mut buffer[..1])? != 0 {
                    return Err(failure("本地文件大小发生变化。"));
                }
                writer.write_all(&[0; BLOCK][..padding(size)])?;
            }
        }
        writer.write_all(&[0; BLOCK * 2])?;
        writer.flush()?;
    }
    channel.send_eof()?;
    finish(channel)?;
    check_stop(stop)?;
    let from = join(stage, &dest[base..]);
    remote.sftp.rename(
        Path::new(&from),
        Path::new(dest),
        Some(RenameFlags::empty()),
    )?;
    Ok(())
}

fn download(
    remote: &Remote,
    plan: &[Item],
    stage: &Path,
    stop: &Stop,
    advance: &mut impl FnMut(u64),
) -> Result<()> {
    let Item::Download {
        remote: source,
        local,
        ..
    } = &plan[0]
    else {
        unreachable!()
    };
    let base = source.rfind('/').unwrap() + 1;
    let mut channel = pack(
        remote,
        parent(source, remote.platform),
        std::iter::once(&source[base..]),
    )?;
    let mut reader = BufReader::with_capacity(128 * 1024, &mut channel);
    // Only paths validated by the SFTP scan may be materialized. Never extract
    // an archive-supplied path, link, device, duplicate, or unexpected size.
    let mut expected = BTreeMap::new();
    for item in plan {
        let Item::Download { remote, .. } = item else {
            unreachable!()
        };
        expected.insert(&remote[base..], item);
    }
    let mut buffer = vec![0; 128 * 1024];
    let mut block = [0; BLOCK];
    while !expected.is_empty() {
        check_stop(stop)?;
        reader.read_exact(&mut block)?;
        let (name, dir, size, _) = parse_header(&block)?;
        let item = expected
            .remove(name.as_str())
            .ok_or_else(|| failure("打包流包含未知条目。"))?;
        if item.dir() != dir || item.size() != size {
            return Err(failure("远端文件发生变化。"));
        }
        let path = stage.join(item_path(item).strip_prefix(local.parent().unwrap())?);
        if dir {
            fs::create_dir(path)?;
        } else {
            let mut file = File::create_new(path)?;
            copy_exact(&mut reader, &mut file, size, &mut buffer, stop, advance)?;
            reader.read_exact(&mut block[..padding(size)])?;
        }
    }
    check_end(reader)?;
    finish(channel)?;
    for item in plan.iter().rev() {
        check_stop(stop)?;
        let Item::Download { stat, .. } = item else {
            unreachable!()
        };
        set_windows_attributes(
            &stage.join(item_path(item).strip_prefix(local.parent().unwrap())?),
            stat,
        )?;
    }
    check_stop(stop)?;
    fs::rename(stage.join(local.file_name().unwrap()), local)?;
    Ok(())
}

fn item_path(item: &Item) -> &Path {
    match item {
        Item::Download { local, .. } | Item::Upload { local, .. } => local,
    }
}

fn copy_exact(
    input: &mut impl Read,
    output: &mut impl Write,
    mut bytes: u64,
    buffer: &mut [u8],
    stop: &Stop,
    advance: &mut impl FnMut(u64),
) -> Result<()> {
    while bytes > 0 {
        check_stop(stop)?;
        let n = bytes.min(buffer.len() as u64) as usize;
        input.read_exact(&mut buffer[..n])?;
        output.write_all(&buffer[..n])?;
        bytes -= n as u64;
        advance(n as u64);
    }
    Ok(())
}

pub(super) fn check_end(mut reader: BufReader<&mut Channel>) -> Result<()> {
    let mut block = [0; BLOCK * 2];
    reader.read_exact(&mut block)?;
    if block != [0; BLOCK * 2] || reader.buffer().iter().any(|b| *b != 0) {
        return Err(failure("打包流未正常结束。"));
    }
    Ok(())
}

pub(super) fn padding(size: u64) -> usize {
    (BLOCK - size as usize % BLOCK) % BLOCK
}

fn checksum(block: &[u8; BLOCK]) -> u64 {
    block[..148]
        .iter()
        .chain(&block[156..])
        .map(|b| *b as u64)
        .sum::<u64>()
        + 8 * 32
}

pub(super) fn header(
    path: &str,
    dir: bool,
    size: u64,
    mode: u32,
    modified: u64,
) -> Result<[u8; BLOCK]> {
    let mut block = [0; BLOCK];
    let name = if path.len() <= 100 {
        path
    } else {
        let split = path
            .match_indices('/')
            .find(|(i, _)| *i <= 155 && path.len() - i - 1 <= 100)
            .ok_or_else(|| failure("打包路径过长。"))?
            .0;
        block[345..345 + split].copy_from_slice(&path.as_bytes()[..split]);
        &path[split + 1..]
    };
    block[..name.len()].copy_from_slice(name.as_bytes());
    if size >= 1 << 33 || modified >= 1 << 33 {
        return Err(failure("超出 USTAR 限制。"));
    }
    block[100..107].copy_from_slice(format!("{:07o}", mode & 0o777).as_bytes());
    block[108..115].fill(b'0');
    block[116..123].fill(b'0');
    block[124..135].copy_from_slice(format!("{size:011o}").as_bytes());
    block[136..147].copy_from_slice(format!("{modified:011o}").as_bytes());
    block[156] = if dir { b'5' } else { b'0' };
    block[257..265].copy_from_slice(b"ustar\x0000");
    let sum = checksum(&block);
    block[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    Ok(block)
}

pub(super) fn parse_header(block: &[u8; BLOCK]) -> Result<(String, bool, u64, u64)> {
    fn field(bytes: &[u8]) -> Result<&str> {
        Ok(std::str::from_utf8(
            bytes.split(|b| *b == 0).next().unwrap(),
        )?)
    }
    let octal = |bytes: &[u8]| -> Result<u64> { Ok(u64::from_str_radix(field(bytes)?.trim(), 8)?) };
    if !matches!(block[156], b'0' | 0 | b'5')
        || &block[257..262] != b"ustar"
        || octal(&block[148..156])? != checksum(block)
    {
        return Err(failure("无效或不支持的打包格式。"));
    }
    let prefix = field(&block[345..500])?;
    let name = field(&block[..100])?.trim_end_matches('/');
    let name = if prefix.is_empty() {
        name.into()
    } else {
        join(prefix, name)
    };
    Ok((
        name,
        block[156] == b'5',
        octal(&block[124..136])?,
        octal(&block[136..148])?,
    ))
}
