//! Connection data and validation. The on-disk field names also serve older clients.
use super::{
    Extensions,
    secret::{protect, unprotect},
};
use serde::{Deserialize, Serialize};
use std::{io, path::PathBuf};
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    #[default]
    Linux,
    Windows,
}

impl Platform {
    pub fn defaults(self) -> (&'static str, &'static str) {
        match self {
            Self::Linux => ("root", "/"),
            Self::Windows => ("", "/C:/"),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    #[serde(flatten)]
    pub target: Endpoint,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jumps: Vec<Endpoint>,
    #[serde(default = "default_path")]
    pub path: String,
    #[serde(default)]
    pub platform: Platform,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Endpoint {
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub user: String,
    /// An empty path means agent/default identity. None keeps legacy password login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_file: Option<PathBuf>,
    pub(super) secret: Vec<u8>,
    // The target is flattened into its profile. Keep unrecognised fields
    // with their endpoint so the same rule also covers each jump host.
    #[serde(flatten)]
    extra: Extensions,
}

fn default_port() -> u16 {
    22
}

fn default_path() -> String {
    ".".into()
}

pub enum Login {
    Password(Zeroizing<String>),
    Key(PathBuf),
}

impl From<Zeroizing<String>> for Login {
    fn from(password: Zeroizing<String>) -> Self {
        Self::Password(password)
    }
}

impl Endpoint {
    pub fn new(
        host: String,
        port: u16,
        user: String,
        login: impl Into<Login>,
        previous: Option<&Self>,
    ) -> io::Result<Self> {
        let invalid = |message| io::Error::new(io::ErrorKind::InvalidInput, message);
        if host.is_empty() || user.is_empty() || port == 0 {
            return Err(invalid("请输入主机、端口和用户名。"));
        }
        if host.contains(char::is_whitespace) || host.contains(['/', '\\', '\0']) {
            return Err(invalid("主机应为主机名或 IP 地址。"));
        }
        let (key_file, secret) = match login.into() {
            Login::Key(path) => (Some(path), Vec::new()),
            Login::Password(password) if password.is_empty() => {
                let saved = previous
                    .filter(|p| p.key_file.is_none() && !p.secret.is_empty())
                    .ok_or_else(|| invalid("请输入 SSH 密码。"))?;
                (None, saved.secret.clone())
            }
            Login::Password(password) => (None, protect(password.as_bytes())?),
        };
        Ok(Self {
            host,
            port,
            user,
            key_file,
            secret,
            extra: previous.map_or_default(|endpoint| endpoint.extra.clone()),
        })
    }

    pub fn address(&self) -> String {
        format!(
            "[{}]:{}",
            self.host.trim_matches(['[', ']']).to_lowercase(),
            self.port
        )
    }

    pub fn password(&self) -> io::Result<Zeroizing<String>> {
        unprotect(&self.secret)
    }
}

impl Profile {
    pub fn new(
        name: String,
        host: String,
        port: u16,
        user: String,
        path: String,
        login: impl Into<Login>,
        previous: Option<&Self>,
    ) -> io::Result<Self> {
        if name.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "请输入连接名称。",
            ));
        }
        let target = Endpoint::new(host, port, user, login, previous.map(|p| &p.target))?;
        let path = if path.is_empty() {
            default_path()
        } else {
            path
        };
        Ok(Self {
            name,
            target,
            jumps: Vec::new(),
            path,
            platform: previous.map_or_default(|profile| profile.platform),
        })
    }
}
