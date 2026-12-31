//! A route may be retried only before publication and after both peers have
//! stopped writing. An unconfirmed push must leave its stage for inspection.
use super::{Endpoint, Link, Plan, Request, direct, packed, relay};
use crate::{
    remote::{Remote, Result, failure, join},
    storage::unique_id,
    transfer::{Reporter, Route, Stop, cleanup, stream},
};
use std::{fs::File, io::Read, path::Path};

#[derive(Default, PartialEq, Eq)]
enum Attempt {
    #[default]
    Copying,
    AwaitingPush,
    AwaitingPack,
    Publishing,
}

pub(in crate::transfer) fn receive(
    remote: &Remote,
    pipe: File,
    target: String,
    stop: &Stop,
    progress: &mut Reporter,
) -> Result<usize> {
    let mut link = Link::new(pipe, stop)?;
    let plan: Plan = link.read()?;
    let _lock = plan.reserve(remote, &target, stop)?;
    plan.start(progress);
    let mut pack_failure = None;
    for route in [Route::Pull, Route::Push, Route::Packed, Route::Relay] {
        stop.check()?;
        if route == Route::Packed && !packed::eligible(&plan) {
            continue;
        }
        let stage = join(&target, &format!(".sftpier-{}.partial", unique_id()));
        let _stage_lock = remote.locks()?.tree(&stage).lock()?;
        remote.sftp.mkdir(Path::new(&stage), 0o700)?;
        let mut attempt = Attempt::default();
        let result = copy(
            remote,
            &plan,
            &stage,
            route,
            &mut link,
            progress,
            &mut attempt,
        )
        .and_then(|()| {
            stop.check()?;
            link.available()?;
            attempt = Attempt::Publishing;
            publish(remote, &plan, &stage, &target)
        });
        let Err(cause) = result else {
            let _ = remote.sftp.rmdir(Path::new(&stage));
            let _ = link.frame(&Request::Finish(route));
            progress.finish(route);
            return Ok(plan.nodes.len());
        };

        if attempt == Attempt::AwaitingPush {
            return Err(cleanup::leftover(
                cause.as_ref(),
                &stage,
                "源端直传退出状态未确认",
            ));
        }
        cleanup::clean_remote(remote, &stage, stop, cause.as_ref(), progress)?;
        stop.check()?;
        if attempt != Attempt::Copying {
            return Err(cause);
        }
        match route {
            Route::Packed => {
                progress.fallback(cause.as_ref());
                pack_failure = Some(cause);
            }
            Route::Relay => {
                return Err(match pack_failure {
                    Some(first) => failure(format!("打包失败：{first}\nSFTP 中转失败：{cause}")),
                    None => cause,
                });
            }
            Route::Pull | Route::Push => {}
        }
    }
    Err(failure("跨窗口传输失败。"))
}

fn copy(
    remote: &Remote,
    plan: &Plan,
    stage: &str,
    route: Route,
    link: &mut Link,
    progress: &mut Reporter,
    attempt: &mut Attempt,
) -> Result<()> {
    let stop = link.stop;
    if route != Route::Packed {
        for node in plan.nodes.iter().filter(|node| node.dir) {
            stop.check()?;
            remote
                .sftp
                .mkdir(Path::new(&join(stage, &node.path)), 0o700)?;
        }
    }
    let copied = match route {
        Route::Pull => direct::copy(remote, &plan.origin, plan, stage, false, link).is_ok(),
        Route::Push => {
            let endpoint = Endpoint::from_remote(remote)?;
            *attempt = Attempt::AwaitingPush;
            link.frame(&Request::Push(endpoint, stage.into()))?;
            let sent = link.read::<bool>()?;
            *attempt = Attempt::Copying;
            sent
        }
        Route::Relay => receive_files(remote, plan, stage, link, progress)?,
        Route::Packed => {
            *attempt = Attempt::AwaitingPack;
            let error = packed::receive(remote, plan, stage, link, progress)?;
            *attempt = Attempt::Copying;
            if let Some(error) = error {
                return Err(failure(error));
            }
            stop.check()?;
            if !packed::verify(remote, plan, stage, stop)? {
                return Err(failure("解包后的文件与传输清单不符。"));
            }
            return Ok(());
        }
    };
    stop.check()?;
    if !copied {
        return Err(failure("主机直传不可用。"));
    }
    for node in plan.nodes.iter().rev() {
        stop.check()?;
        let dest = join(stage, &node.path);
        let path = Path::new(&dest);
        if !node.matches(&remote.sftp.lstat(path)?) {
            return Err(failure(format!("目标文件校验失败：{}", node.path)));
        }
        node.restore(remote, path)?;
    }
    Ok(())
}

fn receive_files(
    remote: &Remote,
    plan: &Plan,
    stage: &str,
    link: &mut Link,
    progress: &mut Reporter,
) -> Result<bool> {
    let stop = link.stop;
    link.frame(&Request::Relay)?;
    relay(plan, progress, |node, advance| {
        let mut output = remote.exclusive(&join(stage, &node.path), 0o600)?;
        stream(
            &mut Read::by_ref(link).take(node.size),
            &mut output,
            stop,
            advance,
        )?;
        output.close()?;
        Ok(())
    })?;
    link.read::<bool>()
}

fn publish(remote: &Remote, plan: &Plan, stage: &str, target: &str) -> Result<()> {
    let rename = |from: &str, to: &str| -> Result<()> {
        if remote.exists(to)? {
            return Err(failure(format!("目标已存在：{to}")));
        }
        remote.publish_new(from, to)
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
