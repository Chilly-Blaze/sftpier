//! Two workers coordinate over one local pipe. The sender owns the source
//! lock and the receiver alone publishes names on the destination.
mod direct;
mod link;
mod manifest;
mod packed;
mod receive;
#[cfg(test)]
mod tests;

use super::{Phase, Reporter, Route, Stop, stream};
use crate::remote::{Remote, Result, failure, join};
use link::Link;
use manifest::{Endpoint, Node, Plan};
pub(super) use receive::receive;
use serde::{Deserialize, Serialize};
use std::{fs::File, io::Read, path::Path};

#[derive(Serialize, Deserialize)]
enum Request {
    Push(Endpoint, String),
    PackV2,
    Pack,
    AbortPack,
    Relay,
    Finish(Route),
}

pub(super) fn send(
    remote: &mut Remote,
    pipe: File,
    source: String,
    names: Vec<String>,
    stop: &Stop,
    progress: &mut Reporter,
) -> Result<usize> {
    let mut link = Link::new(pipe, stop)?;
    let (plan, _lock) = Plan::scan(remote, source, names, &mut || {
        stop.check()?;
        link.available()?;
        Ok(())
    })?;
    link.frame(&plan)?;
    plan.start(progress);
    loop {
        match link.read::<Request>()? {
            Request::Push(destination, stage) => {
                let sent = direct::copy(remote, &destination, &plan, &stage, true, &link);
                stop.check()?;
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
                    progress,
                    matches!(request, Request::PackV2),
                )?;
            }
            // A failed unpack can signal abort just after the last block was sent.
            Request::AbortPack => {}
            Request::Relay => {
                stop.reconnect(remote)?;
                relay(&plan, progress, |node, advance| {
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
                progress.finish(route);
                return Ok(plan.nodes.len());
            }
        }
    }
}

fn relay(
    plan: &Plan,
    progress: &mut Reporter,
    mut copy: impl FnMut(&Node, &mut dyn FnMut(u64)) -> Result<()>,
) -> Result<()> {
    progress.state.bytes = 0;
    progress.state.done = 0;
    for node in &plan.nodes {
        progress.state.phase = Phase::Relay(node.path.clone());
        let before = progress.state.bytes;
        if !node.dir {
            copy(node, &mut |n| progress.advance(n, 0))?;
        }
        if progress.state.bytes - before != node.size {
            return Err(failure(format!("文件长度不符：{}", node.path)));
        }
        progress.advance(0, 1);
    }
    progress.send();
    Ok(())
}
