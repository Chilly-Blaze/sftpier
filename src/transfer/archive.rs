//! Stream preflighted directories over tar. A stream failure can fall back to
//! SFTP only after cleanup. Publication errors must never start a second copy.
mod ustar;
use super::{
    Phase, Progress, Reporter, Stop,
    cleanup::clean_remote,
    local::{mode, set_windows_attributes, timestamp},
    plan::Item,
};
use crate::remote::{command::quoted, exec::Exec};
use crate::{
    config::Platform,
    file_io::{CHUNK, remove_staging},
    remote::{Remote, Result, failure, join, parent},
    storage::unique_id,
};
use std::{
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Write},
    path::Path,
};
pub(super) use ustar::{BLOCK, Manifest, Member, header, padding};

pub(super) const MIN_FILES: usize = 32;

pub(super) fn try_stream(
    remote: &mut Remote,
    plan: &[Item],
    stop: &Stop,
    progress: &mut Reporter,
) -> Result<bool> {
    if !plan[0].dir() || plan.iter().filter(|i| !i.dir()).take(MIN_FILES).count() < MIN_FILES {
        return Ok(false);
    }
    let before = progress.state.clone();
    progress.start(Phase::Archive);
    let stage = format!(".sftpier-{}.partial", unique_id());
    let mut advance = |bytes, done| progress.advance(bytes, done);
    let result = match &plan[0] {
        Item::Upload { remote: dest, .. } => {
            if remote.exists(dest)? {
                return Err(failure(format!("目标已存在：{dest}")));
            }
            let stage = join(parent(dest, remote.platform), &stage);
            let _lock = remote.locks()?.tree(&stage).lock()?;
            remote.sftp.mkdir(Path::new(&stage), 0o700)?;
            let sent = with_position(
                upload(remote, plan, &stage, stop, &mut advance),
                &progress.state,
            );
            if let Err(e) = &sent {
                clean_remote(remote, &stage, stop, e.as_ref(), progress)?;
            } else {
                let publish = stop.check().map_err(Into::into).and_then(|()| {
                    let name = dest.rsplit('/').next().unwrap();
                    remote.publish_new(&join(&stage, name), dest)
                });
                if let Err(e) = publish {
                    clean_remote(remote, &stage, stop, e.as_ref(), progress)?;
                    return Err(e);
                }
                // After publication a failed cleanup must never cause a second upload.
                let _ = remote.sftp.rmdir(Path::new(&stage));
            }
            sent
        }
        Item::Download { local, .. } => {
            let stage = local.with_file_name(stage);
            let _lock = remote.locks()?.local_tree(&stage)?.lock()?;
            fs::create_dir(&stage)?;
            let received = with_position(
                download(remote, plan, &stage, stop, &mut advance),
                &progress.state,
            );
            let publish = if received.is_ok() {
                stop.check().map_err(Into::into).and_then(|()| {
                    fs::rename(stage.join(local.file_name().unwrap()), local)?;
                    Ok(())
                })
            } else {
                Ok(())
            };
            remove_staging(&stage);
            if let Err(e) = received.as_ref().and(publish.as_ref())
                && stage.try_exists().unwrap_or(true)
            {
                return Err(super::failure::leftovers(format!(
                    "{e}\n本地暂存目录：{}",
                    stage.display()
                )));
            }
            publish?;
            received
        }
    };
    if let Err(error) = result {
        stop.check()?;
        stop.reconnect(remote)
            .map_err(|e| failure(format!("{error}\n重新连接失败：{e}")))?;
        progress.state = before;
        progress.fallback(error.as_ref());
        return Ok(false);
    }
    progress.send();
    Ok(true)
}

pub(super) fn with_position<T>(result: Result<T>, progress: &Progress) -> Result<T> {
    result.map_err(|e| {
        if e.downcast_ref::<io::Error>()
            .is_some_and(|e| e.kind() == io::ErrorKind::TimedOut)
        {
            failure(format!(
                "{e}\n已传 {} / {} 字节。",
                progress.bytes, progress.total
            ))
        } else {
            e
        }
    })
}

pub(super) fn pack<'a>(
    remote: &'a Remote,
    stop: &'a Stop,
    directory: &str,
    names: impl Iterator<Item = impl AsRef<str>>,
) -> Result<Exec<'a>> {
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
    exec(remote, stop, &args)
}

pub(super) fn unpack<'a>(remote: &'a Remote, stop: &'a Stop, stage: &str) -> Result<Exec<'a>> {
    let mut channel = exec(
        remote,
        stop,
        &format!("-xf - -C {}", quoted(remote.platform, stage)?),
    )?;
    channel.require_process_exit();
    Ok(channel)
}

fn exec<'a>(remote: &'a Remote, stop: &'a Stop, args: &str) -> Result<Exec<'a>> {
    let tar = if remote.platform == Platform::Windows {
        "tar.exe"
    } else {
        "tar"
    };
    Exec::open(remote, stop, &format!("{tar} {args}"))
}

pub(super) fn read_archive(
    mut channel: Exec<'_>,
    stop: &Stop,
    manifest: Manifest<'_>,
    consume: &mut dyn FnMut(usize, &mut dyn Read) -> Result<()>,
) -> Result<()> {
    let mut reader = BufReader::with_capacity(CHUNK, &mut channel);
    manifest.read(&mut reader, &|| Ok(stop.check()?), consume)?;
    if reader.buffer().iter().any(|b| *b != 0) {
        return Err(failure("打包流未正常结束。"));
    }
    drop(reader);
    // Accept only the zero padding at the end of a tar record.
    let mut tail = Vec::new();
    Read::by_ref(&mut channel)
        .take(65537)
        .read_to_end(&mut tail)?;
    if tail.len() > 65536 || tail.iter().any(|b| *b != 0) {
        return Err(failure("打包流尾部异常。"));
    }
    channel.close("tar")
}

fn upload(
    remote: &Remote,
    plan: &[Item],
    stage: &str,
    stop: &Stop,
    advance: &mut impl FnMut(u64, usize),
) -> Result<()> {
    let Item::Upload { remote: dest, .. } = &plan[0] else {
        unreachable!()
    };
    let base = dest.rfind('/').unwrap() + 1;
    let mut channel = unpack(remote, stop, stage)?;
    let mut writer = BufWriter::with_capacity(CHUNK, &mut channel);
    let sent = (|| {
        let mut buffer = vec![0; CHUNK];
        for item in plan {
            stop.check()?;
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
                copy_exact(&mut file, &mut writer, size, &mut buffer, stop, &mut |n| {
                    advance(n, 0)
                })?;
                if file.read(&mut buffer[..1])? != 0 {
                    return Err(failure("本地文件大小发生变化。"));
                }
                writer.write_all(&[0; BLOCK][..padding(size)])?;
            }
            advance(0, 1);
        }
        writer.write_all(&[0; BLOCK * 2])?;
        writer.flush()?;
        Ok(())
    })();
    // Drop must not retry buffered writes after an error or cancellation.
    let _ = writer.into_parts();
    if let Err(e) = sent {
        channel.abort_input();
        return Err(e);
    }
    channel.finish_input("tar")
}

fn download(
    remote: &Remote,
    plan: &[Item],
    stage: &Path,
    stop: &Stop,
    advance: &mut impl FnMut(u64, usize),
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
    let channel = pack(
        remote,
        stop,
        parent(source, remote.platform),
        std::iter::once(&source[base..]),
    )?;
    let manifest = Manifest::new(plan.iter().map(|item| {
        let Item::Download { remote, stat, .. } = item else {
            unreachable!()
        };
        Member {
            name: &remote[base..],
            dir: item.dir(),
            size: item.size(),
            modified: stat.mtime,
        }
    }))?;
    let staged = |item: &Item| -> Result<_> {
        Ok(stage.join(item.local().strip_prefix(local.parent().unwrap())?))
    };
    let mut buffer = vec![0; CHUNK];
    read_archive(channel, stop, manifest, &mut |index, reader| {
        let item = &plan[index];
        let path = staged(item)?;
        if item.dir() {
            fs::create_dir(path)?;
        } else {
            let mut file = File::create_new(path)?;
            copy_exact(
                reader,
                &mut file,
                item.size(),
                &mut buffer,
                stop,
                &mut |n| advance(n, 0),
            )?;
        }
        advance(0, 1);
        Ok(())
    })?;
    for item in plan.iter().rev() {
        stop.check()?;
        let Item::Download { stat, .. } = item else {
            unreachable!()
        };
        set_windows_attributes(&staged(item)?, stat)?;
    }
    Ok(())
}

fn copy_exact(
    input: &mut dyn Read,
    output: &mut dyn Write,
    mut bytes: u64,
    buffer: &mut [u8],
    stop: &Stop,
    advance: &mut dyn FnMut(u64),
) -> Result<()> {
    while bytes > 0 {
        stop.check()?;
        let n = bytes.min(buffer.len() as u64) as usize;
        input.read_exact(&mut buffer[..n])?;
        output.write_all(&buffer[..n])?;
        bytes -= n as u64;
        advance(n as u64);
    }
    Ok(())
}
