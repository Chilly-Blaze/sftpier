//! Dispatch a transfer on the session worker. The socket binding, bulk plan
//! locks, and cleanup journal each have one explicit lifetime.
mod archive;
mod cleanup;
mod copy;
mod local;
mod peer;
mod plan;
mod progress;
#[cfg(test)]
mod tests;
mod upload;

pub(crate) use crate::remote::control::Stop;
pub(crate) use local::remove_staging;
pub(crate) use progress::{Phase, Progress, Route};

use crate::remote::{Entry, Remote, Result, failure};
use plan::Plan;
use progress::Reporter;
use std::{
    fs::File,
    io::{Read, Write},
    path::PathBuf,
};

pub enum CollisionChoice {
    Overwrite,
    Rename(String),
    Cancel,
}

pub(crate) struct Collision<'a> {
    pub name: &'a str,
    pub overwrite: bool,
    pub directory: bool,
}

type Resolve<'a> = dyn FnMut(Collision<'_>) -> Result<CollisionChoice> + 'a;

pub enum Transfer {
    Send {
        pipe: File,
        source: String,
        names: Vec<String>,
    },
    Receive {
        pipe: File,
        target: String,
    },
    Upload {
        paths: Vec<PathBuf>,
        target: String,
    },
    Download {
        entries: Vec<Entry>,
        source: String,
        target: PathBuf,
    },
}

pub fn run(
    remote: &mut Remote,
    transfer: Transfer,
    stop: &Stop,
    mut report: impl FnMut(Progress),
    resolve: &mut Resolve,
) -> Result<usize> {
    let _binding = stop.attach(remote)?;
    let result = stop.reconnect(remote).and_then(|()| {
        let mut progress = Reporter::new(&mut report);
        let plan = match transfer {
            Transfer::Send {
                pipe,
                source,
                names,
            } => {
                return peer::send(remote, pipe, source, names, stop, &mut progress);
            }
            Transfer::Receive { pipe, target } => {
                return peer::receive(remote, pipe, target, stop, &mut progress);
            }
            Transfer::Upload { paths, target } => {
                Plan::upload(remote, paths, &target, stop, resolve)?
            }
            Transfer::Download {
                entries,
                source,
                target,
            } => Plan::download(remote, entries, &source, &target, stop)?,
        };
        copy::execute(remote, &plan, stop, &mut progress)
    });
    if stop.forced() {
        remote.interrupt();
        if let Err(error) = result {
            return Err(if error.to_string().contains("已取消") {
                error
            } else {
                failure(format!("传输已取消。\n{error}"))
            });
        }
    }
    result
}

fn stream(
    input: &mut dyn Read,
    output: &mut dyn Write,
    stop: &Stop,
    progress: &mut dyn FnMut(u64),
) -> Result<()> {
    Ok(crate::file_io::copy(
        input,
        output,
        &|| stop.check(),
        &mut |block| progress(block.len() as u64),
    )?)
}
