//! Only manifest indices and bounded file chunks cross the pipe. Neither tar
//! headers nor the remote shell's output are forwarded to the other host.
use super::*;
use archive::BLOCK;
use std::{
    collections::BTreeMap,
    io::{BufReader, BufWriter},
};

const CHUNK: usize = 128 * 1024;
const END: u32 = u32::MAX;
const FAILED: u32 = END - 1;

pub(super) fn eligible(plan: &Plan) -> bool {
    plan.nodes.iter().all(|n| n.size < 1 << 33)
        && plan.nodes.iter().filter(|n| !n.dir).count() >= archive::MIN_FILES
}

pub(super) fn send(
    remote: &mut Remote,
    plan: &Plan,
    link: &mut Link,
    progress: &mut Progress,
    report: &mut impl FnMut(Progress),
    send_detail: bool,
) -> Result<()> {
    let stop = link.stop;
    let mut pipe = BufWriter::with_capacity(CHUNK, link);
    let mut last = Instant::now() - Duration::from_secs(1);
    let result = (|| -> Result<()> {
        remote.ensure_connected_if(|| check_stop(stop))?;
        stop.bind(remote)?;
        let mut channel = archive::pack(remote, stop, &plan.source, plan.roots().map(|n| &n.path))?;
        let mut reader = BufReader::with_capacity(CHUNK, &mut channel);
        let mut expected: BTreeMap<_, _> = plan
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| (node.path.as_str(), index))
            .collect();
        let mut block = [0; BLOCK];
        let mut buffer = vec![0; CHUNK];
        while !expected.is_empty() {
            check_stop(stop)?;
            reader.read_exact(&mut block)?;
            let (path, dir, size, modified) = archive::parse_header(&block)?;
            let index = expected
                .remove(path.as_str())
                .ok_or_else(|| failure("打包流包含未知条目。"))?;
            let node = &plan.nodes[index];
            if dir != node.dir
                || size != node.size
                || (!dir && node.modified.is_some_and(|t| t != modified))
            {
                return Err(failure("远端文件发生变化。"));
            }
            progress.item = format!("打包中转 · {path}");
            let mut left = size;
            loop {
                check_stop(stop)?;
                if pipe.get_ref().available()? != 0 {
                    return Err(failure("目标端已停止解包。"));
                }
                let len = left.min(CHUNK as u64) as usize;
                // Read a complete chunk before announcing it. Even a truncated
                // source can then send FAILED at the next index boundary.
                reader.read_exact(&mut buffer[..len])?;
                pipe.write_all(&(index as u32).to_le_bytes())?;
                pipe.write_all(&buffer[..len])?;
                if len > 0 {
                    update(len as u64, progress, &mut last, report);
                }
                left -= len as u64;
                if left == 0 {
                    break;
                }
            }
            reader.read_exact(&mut block[..archive::padding(size)])?;
            progress.done += 1;
        }
        archive::check_end(reader)?;
        archive::finish(channel)
    })();
    check_stop(stop)?;
    let result = archive::with_position(result, progress);
    let status = if result.is_ok() { END } else { FAILED };
    pipe.write_all(&status.to_le_bytes())?;
    // Flushing a Windows named pipe waits for the consumer. Only flush the
    // userspace buffer, so a cancelling peer can close its end immediately.
    let link = pipe.into_inner().map_err(|e| e.into_error())?;
    if let Err(error) = result {
        if send_detail {
            link.frame(&error.to_string())?;
        }
        archive::fallback(progress, report, error.as_ref());
    }
    Ok(())
}

pub(super) fn receive(
    remote: &Remote,
    plan: &Plan,
    stage: &str,
    link: &mut Link,
    progress: &mut Progress,
    report: &mut impl FnMut(Progress),
) -> Result<Option<String>> {
    let stop = link.stop;
    let channel = match archive::unpack(remote, stop, stage) {
        Ok(channel) => channel,
        Err(e) => return Ok(Some(e.to_string())),
    };
    link.frame(if plan.pack_details {
        &Request::PackV2
    } else {
        &Request::Pack
    })?;
    let mut writer = BufWriter::with_capacity(CHUNK, channel);
    let received = receive_chunks(plan, link, progress, report, &mut writer);
    // Wait for the extractor to stop before cleaning its directory, including
    // on cancellation or when only part of the archive was transmitted.
    let (channel, _) = writer.into_parts();
    match received {
        Ok(None) => {
            let finished = channel.finish_input("tar");
            Ok(archive::with_position(finished, progress)
                .err()
                .map(|e| e.to_string()))
        }
        result => {
            channel.abort_input();
            result
        }
    }
}

fn receive_chunks(
    plan: &Plan,
    link: &mut Link,
    progress: &mut Progress,
    report: &mut impl FnMut(Progress),
    writer: &mut impl Write,
) -> Result<Option<String>> {
    let stop = link.stop;
    let mut reader = BufReader::with_capacity(CHUNK, link);
    let mut buffer = vec![0; CHUNK];
    let mut last = Instant::now() - Duration::from_secs(1);
    let mut seen = vec![false; plan.nodes.len()];
    let mut write_error = None;
    let mut left = 0;
    let mut current = 0;
    loop {
        check_stop(stop)?;
        let mut bytes = [0; 4];
        reader.read_exact(&mut bytes)?;
        let index = u32::from_le_bytes(bytes);
        match index {
            FAILED => {
                if !plan.pack_details {
                    return Ok(Some(write_error.unwrap_or_else(|| "源端打包失败。".into())));
                }
                let mut len = [0; 4];
                reader.read_exact(&mut len)?;
                let source_error: String = super::read_frame(&mut reader, len, 128 * 1024)?;
                return Ok(Some(write_error.unwrap_or(source_error)));
            }
            END => break,
            _ => {}
        }
        let i = index as usize;
        let node = plan
            .nodes
            .get(i)
            .ok_or_else(|| failure("跨窗口清单索引无效。"))?;
        let first = left == 0;
        if first {
            if seen[i] {
                return Err(failure("打包流条目重复。"));
            }
            seen[i] = true;
            current = i;
            left = node.size;
            progress.item = format!("打包中转 · {}", node.path);
        } else if current != i {
            return Err(failure("打包流条目不完整。"));
        }
        let len = left.min(CHUNK as u64) as usize;
        reader.read_exact(&mut buffer[..len])?;
        left -= len as u64;
        if write_error.is_some() {
            continue;
        }
        let mut write_chunk = || -> Result<()> {
            if first {
                let mode = if node.dir {
                    0o700
                } else {
                    node.mode.unwrap_or(0o600)
                };
                writer.write_all(&archive::header(
                    &node.path,
                    node.dir,
                    node.size,
                    mode,
                    node.modified.unwrap_or_default(),
                )?)?;
            }
            writer.write_all(&buffer[..len])?;
            if left == 0 {
                writer.write_all(&[0; BLOCK][..archive::padding(node.size)])?;
                progress.done += 1;
            }
            Ok(())
        };
        if let Err(error) = write_chunk() {
            // Drain through the terminator before returning to JSON control frames.
            reader.get_mut().frame(&Request::AbortPack)?;
            write_error = archive::with_position::<()>(Err(error), progress)
                .err()
                .map(|e| e.to_string());
        } else if len > 0 {
            update(len as u64, progress, &mut last, report);
        }
    }
    check_stop(stop)?;
    if write_error.is_some() {
        return Ok(write_error);
    }
    if left != 0 || progress.done != plan.nodes.len() {
        return Ok(Some("打包流条目不完整。".into()));
    }
    Ok(writer
        .write_all(&[0; BLOCK * 2])
        .and_then(|()| writer.flush())
        .err()
        .map(|e| e.to_string()))
}

// A directory listing verifies a whole batch of files in one operation. Restore
// attributes individually only where the target's tar/umask changed them.
pub(super) fn verify(remote: &Remote, plan: &Plan, stage: &str, stop: &Stop) -> Result<bool> {
    let mut expected: BTreeMap<_, _> = plan.nodes.iter().map(|n| (n.path.as_str(), n)).collect();
    let mut restore = Vec::new();
    for dir in
        std::iter::once("").chain(plan.nodes.iter().filter(|n| n.dir).map(|n| n.path.as_str()))
    {
        check_stop(stop)?;
        let (entries, skipped) = remote.entries(&join(stage, dir))?;
        if skipped != 0 {
            return Ok(false);
        }
        for entry in entries {
            let path = if dir.is_empty() {
                entry.name
            } else {
                join(dir, &entry.name)
            };
            let Some(node) = expected.remove(path.as_str()) else {
                return Ok(false);
            };
            let stat = entry.stat;
            if !(node.dir && stat.is_dir()
                || !node.dir && stat.is_file() && stat.size == Some(node.size))
            {
                return Ok(false);
            }
            if node.mode != stat.perm.map(|m| m & 0o777) || node.modified != stat.mtime {
                restore.push(node);
            }
        }
    }
    if !expected.is_empty() {
        return Ok(false);
    }
    for node in restore.into_iter().rev() {
        check_stop(stop)?;
        node.restore(remote, Path::new(&join(stage, &node.path)))?;
    }
    Ok(true)
}
