//! Trust-on-first-use is a single locked read/check/write transaction.
use super::data_lock;
use crate::storage::{atomic_json, read_json};
use std::{collections::BTreeMap, io, path::Path};

const HOSTS: &str = "known-hosts.json";

#[derive(Clone, Copy)]
pub(crate) enum HostPolicy {
    Remember,
    RequireKnown,
    Probe,
}

pub(crate) fn known_hosts(base: &Path) -> io::Result<BTreeMap<String, String>> {
    Ok(read_json(&base.join(HOSTS))?.unwrap_or_default())
}

impl HostPolicy {
    pub(crate) fn check(self, base: &Path, endpoint: &str, fingerprint: String) -> io::Result<()> {
        let _lock = data_lock(base)?;
        let mut hosts = known_hosts(base)?;
        match hosts.get(endpoint) {
            Some(expected) if expected != &fingerprint => Err(io::Error::other(format!(
                "服务器主机密钥已变更。连接已中止。\n{endpoint}\n已保存 {expected}\n当前 {fingerprint}"
            ))),
            Some(_) => Ok(()),
            None => match self {
                Self::Probe => Ok(()),
                Self::RequireKnown => Err(io::Error::other("连接需要已保存的主机密钥。")),
                Self::Remember => {
                    hosts.insert(endpoint.to_owned(), fingerprint);
                    atomic_json(&base.join(HOSTS), &hosts)
                }
            },
        }
    }
}

/// Called by migration with both directories locked.
pub(super) fn import(base: &Path, legacy: &Path) -> io::Result<()> {
    let pins = known_hosts(legacy)?;
    if pins.is_empty() {
        return Ok(());
    }
    let mut current = known_hosts(base)?;
    for (endpoint, pin) in pins {
        if current
            .get(&endpoint)
            .is_some_and(|existing| existing != &pin)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("旧版主机指纹与现有记录冲突，已停止迁移：{endpoint}"),
            ));
        }
        current.insert(endpoint, pin);
    }
    atomic_json(&base.join(HOSTS), &current)
}
