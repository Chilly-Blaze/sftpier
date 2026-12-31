//! The on-wire plan preserves compatibility between different SftPier versions.
use crate::{
    config::Platform,
    remote::{Remote, Result, failure, join, require_leaf},
    transfer::{Phase, Reporter, Stop, local_child},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use ssh2::FileStat;
use std::{collections::BTreeSet, fs::File, path::Path};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Endpoint {
    pub(super) host: String,
    pub(super) port: u16,
    pub(super) user: String,
    pub(super) key: String,
}

impl Endpoint {
    pub(super) fn from_remote(remote: &Remote) -> Result<Self> {
        let (key, _) = remote
            .session
            .host_key()
            .ok_or_else(|| failure("无法读取主机密钥。"))?;
        Ok(Self {
            host: remote.profile.target.host.trim_matches(['[', ']']).into(),
            port: remote.profile.target.port,
            user: remote.profile.target.user.clone(),
            key: STANDARD.encode(key),
        })
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Node {
    pub(super) path: String,
    pub(super) size: u64,
    pub(super) dir: bool,
    pub(super) mode: Option<u32>,
    pub(super) modified: Option<u64>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Plan {
    pub(super) origin: Endpoint,
    pub(super) source: String,
    pub(super) nodes: Vec<Node>,
    #[serde(default)]
    pub(super) pack_details: bool,
}

impl Plan {
    pub(super) fn scan(
        remote: &Remote,
        source: String,
        names: Vec<String>,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<(Self, File)> {
        let mut locks = remote.locks()?;
        for name in &names {
            require_leaf(name)?;
            locks.tree(&join(&source, name));
        }
        let lock = locks.lock()?;
        let mut nodes = Vec::new();
        for name in names {
            remote.walk(&source, name, check, &mut |relative, _, stat| {
                let dir = stat.is_dir();
                nodes.push(Node {
                    path: relative.into(),
                    size: if dir {
                        0
                    } else {
                        stat.size.ok_or_else(|| failure("无法读取文件大小。"))?
                    },
                    dir,
                    mode: stat.perm.map(|m| m & 0o777),
                    modified: stat.mtime,
                });
                Ok(())
            })?;
        }
        Ok((
            Self {
                origin: Endpoint::from_remote(remote)?,
                source,
                nodes,
                pack_details: true,
            },
            lock,
        ))
    }

    pub(super) fn reserve(&self, remote: &Remote, target: &str, stop: &Stop) -> Result<File> {
        let mut windows_names = BTreeSet::new();
        for node in &self.nodes {
            stop.check()?;
            if remote.platform == Platform::Windows
                && !windows_names.insert(node.path.to_lowercase())
            {
                return Err(failure(format!("Windows 目标存在重名：{}", node.path)));
            }
            for part in node.path.split('/') {
                require_leaf(part)?;
                if remote.platform == Platform::Windows {
                    local_child(Path::new(""), part)?;
                }
            }
        }
        let mut locks = remote.locks()?;
        for root in self.roots() {
            locks.tree(&join(target, &root.path));
        }
        let lock = locks.lock()?;
        for root in self.roots() {
            if remote.exists(&join(target, &root.path))? {
                return Err(failure(format!("目标已存在：{}", root.path)));
            }
        }
        Ok(lock)
    }

    pub(super) fn roots(&self) -> impl Iterator<Item = &Node> {
        self.nodes.iter().filter(|n| !n.path.contains('/'))
    }

    pub(super) fn start(&self, progress: &mut Reporter) {
        progress.plan(self.nodes.iter().map(|n| n.size));
        progress.start(Phase::Direct);
    }
}

impl Node {
    pub(super) fn matches(&self, stat: &FileStat) -> bool {
        if self.dir {
            stat.is_dir()
        } else {
            stat.is_file() && stat.size == Some(self.size)
        }
    }

    pub(super) fn restore(&self, remote: &Remote, path: &Path) -> Result<()> {
        remote.sftp.setstat(
            path,
            FileStat {
                size: None,
                uid: None,
                gid: None,
                perm: self.mode,
                atime: self.modified,
                mtime: self.modified,
            },
        )?;
        Ok(())
    }
}
