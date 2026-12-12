use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "is_linux")]
    pub platform: Platform,
    secret: Vec<u8>,
}

fn is_linux(platform: &Platform) -> bool {
    *platform == Platform::Linux
}

impl Profile {
    pub fn new(
        name: String,
        host: String,
        port: u16,
        user: String,
        path: String,
        password: Zeroizing<String>,
        previous: Option<&Self>,
    ) -> io::Result<Self> {
        let invalid = |message| io::Error::new(io::ErrorKind::InvalidInput, message);
        if name.is_empty() || host.is_empty() || user.is_empty() || port == 0 {
            return Err(invalid("请输入名称、主机、端口和用户名。"));
        }
        if host.contains(char::is_whitespace) || host.contains(['/', '\\', '\0']) {
            return Err(invalid("主机应为主机名或 IP 地址。"));
        }
        let secret = if password.is_empty() {
            previous
                .map(|p| p.secret.clone())
                .ok_or_else(|| invalid("请输入 SSH 密码。"))?
        } else {
            protect(password.as_bytes())?
        };
        let path = if path.is_empty() { ".".into() } else { path };
        Ok(Self {
            name,
            host,
            port,
            user,
            path,
            platform: previous.map_or_default(|profile| profile.platform),
            secret,
        })
    }

    pub fn password(&self) -> io::Result<Zeroizing<String>> {
        unprotect(&self.secret)
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Store {
    profiles: Vec<Profile>,
}

pub struct Profiles {
    pub base: PathBuf,
    store: Store,
    _lock: File,
}

impl Profiles {
    pub fn open() -> io::Result<Self> {
        let base = std::env::current_exe()?
            .parent()
            .unwrap()
            .join("SftPier-data");
        Self::open_at(base)
    }

    pub fn open_at(base: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&base)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .share_mode(0)
            .open(base.join("instance.lock"))
            .map_err(|e| {
                io::Error::new(
                    e.kind(),
                    format!("无法独占应用数据目录 {}：{e}", base.display()),
                )
            })?;
        let store = match fs::read(base.join("connections.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Store::default(),
            Err(e) => return Err(e),
        };
        Ok(Self {
            base,
            store,
            _lock: lock,
        })
    }

    pub fn items(&self) -> &[Profile] {
        &self.store.profiles
    }

    pub fn change(&mut self, index: Option<usize>, value: Option<Profile>) -> io::Result<()> {
        let mut store = self.store.clone();
        match (index, value) {
            (Some(i), Some(profile)) => store.profiles[i] = profile,
            (None, Some(profile)) => store.profiles.push(profile),
            (Some(i), None) => {
                store.profiles.remove(i);
            }
            (None, None) => return Ok(()),
        }
        atomic_json(&self.base.join("connections.json"), &store)?;
        self.store = store;
        Ok(())
    }
}

pub fn atomic_json(path: &Path, data: &impl Serialize) -> io::Result<()> {
    let tmp = path.with_extension("json.pending");
    let mut file = File::create(&tmp)?;
    serde_json::to_writer_pretty(&mut file, data)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    drop(file);
    fs::rename(tmp, path)
}

fn protect(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        if CryptProtectData(
            &input,
            null(),
            null(),
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let ciphertext = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Ok(ciphertext)
    }
}

fn unprotect(bytes: &[u8]) -> io::Result<Zeroizing<String>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        if CryptUnprotectData(
            &input,
            null_mut(),
            null(),
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        use zeroize::Zeroize;
        let plaintext = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let result = std::str::from_utf8(plaintext)
            .map(|s| Zeroizing::new(s.to_owned()))
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "密码编码无效。"));
        plaintext.zeroize();
        LocalFree(output.pbData.cast());
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_two_profiles_reopens_and_preserves_password_when_editing() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".work")
            .join(format!("profiles-{}", std::process::id()));
        let mut store = Profiles::open_at(path.clone()).unwrap();
        assert!(Profiles::open_at(path.clone()).is_err());
        for name in ["一", "二"] {
            let p = Profile::new(
                name.into(),
                "localhost".into(),
                22,
                "user".into(),
                "".into(),
                Zeroizing::new("round-trip-credential".into()),
                None,
            )
            .unwrap();
            store.change(None, Some(p)).unwrap();
        }
        let content = fs::read_to_string(path.join("connections.json")).unwrap();
        assert!(!content.contains("round-trip-credential"));
        drop(store);
        let mut store = Profiles::open_at(path.clone()).unwrap();
        assert_eq!(store.items().len(), 2);
        let p = Profile::new(
            "新名称".into(),
            "localhost".into(),
            2222,
            "user".into(),
            "/srv".into(),
            Zeroizing::default(),
            Some(&store.items()[0]),
        )
        .unwrap();
        store.change(Some(0), Some(p)).unwrap();
        store.change(Some(1), None).unwrap();
        assert_eq!(store.items().len(), 1);
        assert_eq!(
            &*store.items()[0].password().unwrap(),
            "round-trip-credential"
        );
        drop(store);
        fs::remove_file(path.join("connections.json")).unwrap();
        fs::remove_file(path.join("instance.lock")).unwrap();
        fs::remove_dir(path).unwrap();
    }
}
