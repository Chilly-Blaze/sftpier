//! Resolve conflicts, reserve all roots, then build a pre-order copy plan.
//! The lock is owned by the plan until publication or rollback finishes.
use super::{Resolve, Stop, upload};
use crate::filename::{local_child, valid_leaf};
use crate::remote::{Entry, MetadataSource, Remote, Result, check_depth, failure, join};
use ssh2::FileStat;
use std::{
    collections::BTreeSet,
    fs::{self, File},
    ops::Range,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};

pub(super) enum Item {
    Upload {
        local: PathBuf,
        remote: String,
        meta: fs::Metadata,
    },
    Download {
        remote: String,
        local: PathBuf,
        stat: FileStat,
    },
}

impl Item {
    pub(super) fn dir(&self) -> bool {
        match self {
            Self::Upload { meta, .. } => meta.is_dir(),
            Self::Download { stat, .. } => stat.is_dir(),
        }
    }

    pub(super) fn size(&self) -> u64 {
        if self.dir() {
            return 0;
        }
        match self {
            Self::Upload { meta, .. } => meta.len(),
            Self::Download { stat, .. } => stat.size.unwrap_or(0),
        }
    }

    pub(super) fn name(&self) -> String {
        let path = self.local();
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }

    pub(super) fn local(&self) -> &Path {
        match self {
            Self::Upload { local, .. } | Self::Download { local, .. } => local,
        }
    }
}

pub(super) struct Plan {
    pub items: Vec<Item>,
    pub groups: Vec<Range<usize>>,
    pub replacements: upload::Replacements,
    _lock: File,
}

impl Plan {
    fn locked(lock: File, replacements: upload::Replacements) -> Self {
        Self {
            items: Vec::new(),
            groups: Vec::new(),
            replacements,
            _lock: lock,
        }
    }

    pub(super) fn upload(
        remote: &Remote,
        paths: Vec<PathBuf>,
        target: &str,
        stop: &Stop,
        resolve: &mut Resolve,
    ) -> Result<Self> {
        let mut locks = remote.locks()?;
        let mut roots = Vec::new();
        let mut names = BTreeSet::new();
        let mut replacements = upload::Replacements::new();
        for local in paths {
            stop.check()?;
            let leaf = local
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| valid_leaf(s))
                .ok_or_else(|| failure(format!("无法上传此名称：{}", local.display())))?;
            let (dest, replacement) =
                upload::destination(remote, target, leaf, &local, &mut names, stop, resolve)?;
            locks.local_tree(&local)?.tree(&dest);
            if let Some(pending) = replacement {
                locks.tree(&pending.target);
                replacements.insert(dest.clone(), pending);
            }
            roots.push((local, dest));
        }
        let mut plan = Self::locked(locks.lock()?, replacements);
        for (local, dest) in roots {
            let start = plan.items.len();
            plan_upload(local, dest, &mut plan.items, stop, 0)?;
            plan.groups.push(start..plan.items.len());
        }
        Ok(plan)
    }

    pub(super) fn download(
        remote: &Remote,
        entries: Vec<Entry>,
        source: &str,
        target: &Path,
        stop: &Stop,
    ) -> Result<Self> {
        if !target.is_dir() {
            return Err(failure("请选择现有本地目录。"));
        }
        let mut locks = remote.locks()?;
        for entry in &entries {
            stop.check()?;
            locks
                .tree(&join(source, &entry.name))
                .local_tree(&local_child(target, &entry.name)?)?;
        }
        let mut plan = Self::locked(locks.lock()?, upload::Replacements::new());
        for entry in entries {
            let start = plan.items.len();
            remote.walk(
                source,
                entry.name,
                MetadataSource::Listing,
                &mut || Ok(stop.check()?),
                &mut |relative, path, stat| {
                    // Every parent has already passed Windows leaf validation.
                    let (parent, name) = relative.rsplit_once('/').unwrap_or(("", relative));
                    let local = local_child(&target.join(parent), name)?;
                    if local.try_exists()? {
                        return Err(failure(format!("本地名称已存在：{}", local.display())));
                    }
                    plan.items.push(Item::Download {
                        remote: path.into(),
                        local,
                        stat,
                    });
                    Ok(())
                },
            )?;
            plan.groups.push(start..plan.items.len());
        }
        Ok(plan)
    }
}

fn plan_upload(
    local: PathBuf,
    dest: String,
    plan: &mut Vec<Item>,
    stop: &Stop,
    depth: usize,
) -> Result<()> {
    stop.check()?;
    check_depth(depth)?;
    let meta = fs::symlink_metadata(&local)?;
    if meta.file_attributes() & 0x400 != 0 || !(meta.is_dir() || meta.is_file()) {
        return Err(failure(format!(
            "无法上传链接、重解析点或特殊文件：{}",
            local.display()
        )));
    }
    let dir = meta.is_dir();
    plan.push(Item::Upload {
        local: local.clone(),
        remote: dest.clone(),
        meta,
    });
    if dir {
        for child in fs::read_dir(&local)? {
            let child = child?;
            let name = child.file_name();
            let name = name
                .to_str()
                .filter(|s| valid_leaf(s))
                .ok_or_else(|| failure("本地名称无法上传。"))?;
            plan_upload(child.path(), join(&dest, name), plan, stop, depth + 1)?;
        }
    }
    Ok(())
}
