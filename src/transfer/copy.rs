//! Execute the preflighted groups. An archive and a per-file SFTP copy
//! register the same published paths in the rollback journal.
use super::{
    Phase, Reporter, Stop, archive,
    cleanup::Journal,
    local::{mode, set_windows_attributes, timestamp},
    plan::{Item, Plan},
    stream, upload,
};
use crate::remote::{Remote, Result};
use ssh2::FileStat;
use std::{
    fs::{self, File},
    path::Path,
};

pub(super) fn execute(
    remote: &mut Remote,
    plan: &Plan,
    stop: &Stop,
    progress: &mut Reporter,
) -> Result<usize> {
    progress.plan(plan.items.iter().map(Item::size));
    let mut journal = Journal::default();
    let result = copy_groups(remote, plan, stop, progress, &mut journal)
        .and_then(|()| upload::publish(remote, &plan.replacements, stop, &mut journal));
    if let Err(error) = result {
        return Err(journal.rollback(remote, stop, progress, error));
    }
    progress.send();
    Ok(plan.items.len())
}

fn copy_groups(
    remote: &mut Remote,
    plan: &Plan,
    stop: &Stop,
    progress: &mut Reporter,
    journal: &mut Journal,
) -> Result<()> {
    for range in &plan.groups {
        let group = &plan.items[range.clone()];
        stop.check()?;
        if archive::try_stream(remote, group, stop, progress)? {
            for item in group {
                journal.record(item);
            }
            continue;
        }
        for item in group {
            stop.check()?;
            let phase = Phase::Sftp(item.name());
            if progress.state.done == 0 || progress.state.phase == Phase::Fallback {
                progress.start(phase);
            } else {
                progress.state.phase = phase;
            }
            stop.check()?;
            copy_item(remote, item, stop, progress, journal)?;
            progress.advance(0, 1);
        }
        // Only restore directory timestamps once all of their children exist.
        for item in group.iter().rev() {
            stop.check()?;
            restore(remote, item, &plan.replacements)?;
        }
    }
    Ok(stop.check()?)
}

fn copy_item(
    remote: &Remote,
    item: &Item,
    stop: &Stop,
    progress: &mut Reporter,
    journal: &mut Journal,
) -> Result<()> {
    let mut advance = |bytes| progress.advance(bytes, 0);
    match item {
        Item::Upload {
            local,
            remote: path,
            meta,
        } if !meta.is_dir() => {
            let mut input = File::open(local)?;
            let mut output = remote.exclusive(path, 0o600)?;
            journal.record(item);
            stream(&mut input, &mut output, stop, &mut advance)?;
            output.close()?;
        }
        Item::Download {
            remote: path,
            local,
            stat,
        } if !stat.is_dir() => {
            let mut input = remote.sftp.open(Path::new(path))?;
            let mut output = File::create_new(local)?;
            journal.record(item);
            stream(&mut input, &mut output, stop, &mut advance)?;
            output.sync_all()?;
        }
        Item::Upload { remote: path, .. } => {
            remote.sftp.mkdir(Path::new(path), 0o700)?;
            journal.record(item);
        }
        Item::Download { local, .. } => {
            fs::create_dir(local)?;
            journal.record(item);
        }
    }
    Ok(())
}

fn restore(remote: &Remote, item: &Item, replacements: &upload::Replacements) -> Result<()> {
    match item {
        Item::Upload {
            remote: path, meta, ..
        } => {
            let permissions = replacements
                .get(path)
                .and_then(|p| p.before.mode)
                .unwrap_or_else(|| mode(meta));
            remote.sftp.setstat(
                Path::new(path),
                FileStat {
                    size: None,
                    uid: None,
                    gid: None,
                    perm: Some(permissions),
                    atime: timestamp(meta.accessed()),
                    mtime: timestamp(meta.modified()),
                },
            )?;
        }
        Item::Download { local, stat, .. } => set_windows_attributes(local, stat)?,
    }
    Ok(())
}
