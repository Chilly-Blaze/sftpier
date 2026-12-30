use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::windows::ffi::OsStringExt,
    os::windows::io::{FromRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GetLastError, LocalFree},
    Security::Cryptography::*,
    System::{Com::CoTaskMemFree, Threading::CreateMutexW},
    UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath},
};
use zeroize::Zeroizing;

const DATA_DIR: &str = "SftPier-data";
const CONNECTIONS: &str = "connections.json";
const VERSION: u32 = 1;
type Extensions = BTreeMap<String, serde_json::Value>;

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
    #[serde(flatten)]
    extra: Extensions,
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
    secret: Vec<u8>,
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
            extra: previous.map_or_default(|profile| profile.extra.clone()),
        })
    }

    pub fn reserve(&self) -> io::Result<OwnedHandle> {
        use sha2::{Digest, Sha256};
        let host = self
            .target
            .host
            .trim_matches(['[', ']'])
            .trim_end_matches('.')
            .to_lowercase();
        let host = host
            .parse::<std::net::IpAddr>()
            .map_or(host, |ip| ip.to_string());
        let user = if self.platform == Platform::Windows {
            self.target.user.to_lowercase()
        } else {
            self.target.user.clone()
        };
        let mut digest = Sha256::new();
        for jump in &self.jumps {
            digest.update(jump.address());
            digest.update([0]);
        }
        digest.update(format!("{host}\0{}\0{user}", self.target.port));
        let hash = digest.finalize();
        let name = crate::win::wide(&format!(r"Local\SftPier.Connection.{hash:x}"));
        // Object lifetime, not thread ownership, spans reconnects and monitoring.
        unsafe {
            let raw = CreateMutexW(null(), 0, name.as_ptr());
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let existing = GetLastError() == ERROR_ALREADY_EXISTS;
            let handle = OwnedHandle::from_raw_handle(raw);
            if existing {
                return Err(io::Error::other("此连接已在另一个轻栈窗口中使用。"));
            }
            Ok(handle)
        }
    }
}

#[derive(PartialEq, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    schema_version: u32,
    profiles: Vec<Profile>,
    #[serde(flatten)]
    extra: Extensions,
}

impl Store {
    fn read(base: &Path) -> io::Result<Option<Self>> {
        let path = base.join(CONNECTIONS);
        let Some(mut store) = read_json::<Self>(&path)? else {
            return Ok(None);
        };
        // Unversioned releases use the same profiles array. Upgrade in memory
        // and persist only on import or an explicit user change.
        match store.schema_version {
            0 => store.schema_version = VERSION,
            VERSION => {}
            version => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{} 的配置版本 {version} 需要更新的轻栈。", path.display()),
                ));
            }
        }
        Ok(Some(store))
    }
}

impl Default for Store {
    fn default() -> Self {
        Self {
            schema_version: VERSION,
            profiles: Vec::new(),
            extra: Extensions::new(),
        }
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    serde_json::from_slice(data.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&data))
        .map(Some)
        .map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "无法读取 {}，请检查配置文件（第 {} 行，第 {} 列）。",
                    path.display(),
                    e.line(),
                    e.column()
                ),
            )
        })
}

pub(crate) fn known_hosts(base: &Path) -> io::Result<BTreeMap<String, String>> {
    Ok(read_json(&base.join("known-hosts.json"))?.unwrap_or_default())
}

fn user_data_dir() -> io::Result<PathBuf> {
    let mut path = null_mut();
    unsafe {
        let hr = SHGetKnownFolderPath(&FOLDERID_LocalAppData, 0, null_mut(), &mut path);
        if hr < 0 || path.is_null() {
            CoTaskMemFree(path.cast());
            return Err(io::Error::other(format!(
                "无法定位当前用户的 LocalAppData（{hr:#x}）。"
            )));
        }
        let mut len = 0;
        while *path.add(len) != 0 {
            len += 1;
        }
        let folder = OsString::from_wide(std::slice::from_raw_parts(path, len));
        CoTaskMemFree(path.cast());
        Ok(PathBuf::from(folder).join(DATA_DIR))
    }
}

pub struct Profiles {
    pub base: PathBuf,
    store: Store,
}

// Serialize read-modify-replace across windows, including first-use host pins.
pub fn data_lock(base: &Path) -> io::Result<File> {
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(base.join("instance.lock"))?;
    lock.lock()?;
    Ok(lock)
}

impl Profiles {
    pub fn open() -> io::Result<Self> {
        let legacy = std::env::current_exe()?.with_file_name(DATA_DIR);
        Self::open_migrating(user_data_dir()?, &legacy)
    }

    fn open_migrating(base: PathBuf, legacy: &Path) -> io::Result<Self> {
        fs::create_dir_all(&base)?;
        let _lock = data_lock(&base)?;
        if let Some(store) = Store::read(&base)? {
            return Ok(Self { base, store });
        }
        if !legacy.try_exists()? || legacy.canonicalize()? == base.canonicalize()? {
            return Ok(Self {
                base,
                store: Store::default(),
            });
        }
        // Older builds may still be writing. Never create a lock beside the EXE.
        let _legacy_lock = match File::open(legacy.join("instance.lock")) {
            Ok(file) => {
                file.lock_shared()?;
                Some(file)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let store = Store::read(legacy)?;
        let pins = known_hosts(legacy)?;
        if !pins.is_empty() {
            let mut current = known_hosts(&base)?;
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
            atomic_json(&base.join("known-hosts.json"), &current)?;
        }
        // Publish profiles last. A retry after a partial import merges the
        // same pins, and an explicitly saved empty list stays empty.
        if let Some(store) = &store
            && (!store.profiles.is_empty() || !store.extra.is_empty())
        {
            atomic_json(&base.join(CONNECTIONS), store)?;
        }
        Ok(Self {
            base,
            store: store.unwrap_or_default(),
        })
    }

    pub fn open_at(base: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&base)?;
        let store = Store::read(&base)?.unwrap_or_default();
        Ok(Self { base, store })
    }

    pub fn refresh(&mut self) -> io::Result<bool> {
        let store = Store::read(&self.base)?.unwrap_or_default();
        let changed = self.store != store;
        self.store = store;
        Ok(changed)
    }

    pub fn items(&self) -> &[Profile] {
        &self.store.profiles
    }

    pub fn change(&mut self, index: Option<usize>, value: Option<Profile>) -> io::Result<()> {
        let _lock = data_lock(&self.base)?;
        let mut store = Store::read(&self.base)?.unwrap_or_default();
        if index.is_some() && self.store != store {
            self.store = store;
            return Err(io::Error::other(
                "其他窗口已更新连接列表，请重新选择后操作。",
            ));
        }
        match (index, value) {
            (Some(i), Some(profile)) => store.profiles[i] = profile,
            (None, Some(profile)) => store.profiles.push(profile),
            (Some(i), None) => {
                store.profiles.remove(i);
            }
            (None, None) => return Ok(()),
        }
        atomic_json(&self.base.join(CONNECTIONS), &store)?;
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

    fn sandbox() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".work")
            .join(crate::editor::unique_id())
    }

    #[test]
    fn key_mode_never_reuses_a_password() {
        let make = |login: Login, old: Option<&Profile>| {
            Profile::new(
                "测试".into(),
                "server".into(),
                22,
                "root".into(),
                "/".into(),
                login,
                old,
            )
        };
        let password = make(Login::Password(Zeroizing::new("secret".into())), None).unwrap();
        for path in [PathBuf::new(), PathBuf::from(r"D:\用户\id_rsa")] {
            let key = make(Login::Key(path.clone()), Some(&password)).unwrap();
            let saved: Profile =
                serde_json::from_str(&serde_json::to_string(&key).unwrap()).unwrap();
            assert_eq!(saved.target.key_file, Some(path));
            assert!(saved.target.secret.is_empty());
            assert!(make(Login::Password(Zeroizing::default()), Some(&saved)).is_err());
        }
    }

    #[test]
    fn resolves_the_windows_local_application_folder() -> io::Result<()> {
        let dir = user_data_dir()?;
        assert!(dir.is_absolute());
        assert_eq!(dir.file_name().unwrap(), DATA_DIR);
        assert_eq!(
            dir.parent(),
            Some(Path::new(&std::env::var_os("LOCALAPPDATA").unwrap()))
        );
        Ok(())
    }

    #[test]
    fn imports_once_across_exe_moves_and_round_trips_extensions() -> io::Result<()> {
        let root = sandbox();
        let base = root.join("用户").join(DATA_DIR);
        let legacy = root.join("原位置").join(DATA_DIR);
        let moved = root.join("新位置").join(DATA_DIR);
        fs::create_dir_all(&legacy)?;
        fs::create_dir_all(&moved)?;
        fs::write(moved.join(CONNECTIONS), r#"{"profiles":[]}"#)?;
        assert!(
            Profiles::open_migrating(base.clone(), &moved)?
                .items()
                .is_empty()
        );
        assert!(!base.join(CONNECTIONS).exists());
        drop(File::create(legacy.join("instance.lock"))?);
        let secret = protect(b"migration-test")?;
        let old = serde_json::json!({
            "preferences": {"theme": ["light", 42, null]},
            "profiles": [
                {"name": "旧版", "host": "localhost", "user": "test", "secret": secret,
                 "future": {"tags": ["开发"], "enabled": true}},
                {"name": "Windows", "host": "localhost", "user": "test", "secret": secret,
                 "port": 2222, "path": "/D:/工作", "platform": "windows"}
            ]
        });
        let original = format!("\u{feff}{old}");
        fs::write(legacy.join(CONNECTIONS), &original)?;
        fs::write(
            legacy.join("known-hosts.json"),
            r#"{"[localhost]:22":"SHA256:test"}"#,
        )?;
        let mut profiles = std::thread::scope(|scope| -> io::Result<_> {
            let open = || Profiles::open_migrating(base.clone(), &legacy);
            let other = scope.spawn(open);
            let profiles = open()?;
            assert_eq!(other.join().unwrap()?.items(), profiles.items());
            Ok(profiles)
        })?;
        assert_eq!(profiles.items().len(), 2);
        let first = &profiles.items()[0];
        assert_eq!(first.platform, Platform::Linux);
        assert_eq!(first.target.port, 22);
        assert_eq!(first.path, ".");
        assert_eq!(first.target.secret, secret);
        let edited = Profile::new(
            "编辑后".into(),
            first.target.host.clone(),
            first.target.port,
            first.target.user.clone(),
            first.path.clone(),
            Zeroizing::default(),
            Some(first),
        )?;
        profiles.change(Some(0), Some(edited))?;
        let saved: serde_json::Value = read_json(&base.join(CONNECTIONS))?.unwrap();
        assert_eq!(saved["schema_version"], VERSION);
        assert_eq!(saved["preferences"], old["preferences"]);
        assert_eq!(saved["profiles"][0]["future"], old["profiles"][0]["future"]);
        assert_eq!(saved["profiles"][1], old["profiles"][1]);
        assert_eq!(known_hosts(&base)?, known_hosts(&legacy)?);
        let mut reopened = Profiles::open_migrating(base.clone(), &moved)?;
        assert_eq!(reopened.items(), profiles.items());
        assert_eq!(&*reopened.items()[0].target.password()?, "migration-test");
        reopened.change(Some(1), None)?;
        reopened.change(Some(0), None)?;
        assert!(Profiles::open_migrating(base, &legacy)?.items().is_empty());
        assert_eq!(fs::read_to_string(legacy.join(CONNECTIONS))?, original);
        assert_eq!(fs::read_dir(moved)?.count(), 1);
        fs::remove_dir_all(root)
    }

    #[test]
    fn failed_import_retries_and_incompatible_files_are_never_overwritten() -> io::Result<()> {
        let root = sandbox();
        let base = root.join("user");
        let legacy = root.join("app").join(DATA_DIR);
        fs::create_dir_all(&legacy)?;
        let open = || Profiles::open_migrating(base.clone(), &legacy);
        fs::write(
            legacy.join(CONNECTIONS),
            r#"{"profiles":[{"name":"test","host":"localhost","user":"user","secret":[1]}]}"#,
        )?;
        fs::write(legacy.join("known-hosts.json"), "{")?;
        assert!(open().is_err());
        let path = base.join(CONNECTIONS);
        assert!(!path.exists());
        let pins = base.join("known-hosts.json");
        fs::write(
            legacy.join("known-hosts.json"),
            r#"{"[localhost]:22":"SHA256:a"}"#,
        )?;
        fs::write(&pins, r#"{"[localhost]:22":"SHA256:b"}"#)?;
        assert!(open().is_err());
        assert!(!path.exists());
        assert_eq!(known_hosts(&base)?["[localhost]:22"], "SHA256:b");
        fs::copy(legacy.join("known-hosts.json"), &pins)?;
        let mut profiles = open()?;
        assert_eq!(profiles.items().len(), 1);
        for bad in [
            r#"{"schema_version":2,"profiles":[]}"#,
            "{}",
            "{",
            r#"{"profiles":[{}]}"#,
        ] {
            fs::write(&path, bad)?;
            assert!(open().is_err());
            assert!(profiles.refresh().is_err());
            assert!(profiles.change(Some(0), None).is_err());
            assert_eq!(profiles.items().len(), 1);
            assert_eq!(fs::read_to_string(&path)?, bad);
        }
        fs::remove_dir_all(root)
    }

    #[test]
    fn saves_two_profiles_reopens_and_preserves_password_when_editing() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".work")
            .join(format!("profiles-{}", std::process::id()));
        let mut store = Profiles::open_at(path.clone()).unwrap();
        let mut second = Profiles::open_at(path.clone()).unwrap();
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
            if name == "一" {
                store.change(None, Some(p)).unwrap();
            } else {
                second.change(None, Some(p)).unwrap();
            }
        }
        assert!(store.change(Some(0), None).is_err());
        assert_eq!(store.items().len(), 2);
        let mut alias = store.items()[0].clone();
        alias.target.host = "LOCALHOST.".into();
        alias.path = "/srv".into();
        alias.name = "别名".into();
        let lease = store.items()[0].reserve().unwrap();
        assert!(alias.reserve().is_err());
        alias.target.port += 1;
        assert!(alias.reserve().is_ok());
        drop(lease);
        assert!(store.items()[0].reserve().is_ok());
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
        assert!(second.refresh().unwrap());
        assert_eq!(second.items(), store.items());
        assert_eq!(store.items().len(), 1);
        assert_eq!(
            &*store.items()[0].target.password().unwrap(),
            "round-trip-credential"
        );
        drop(store);
        fs::remove_file(path.join("connections.json")).unwrap();
        fs::remove_file(path.join("instance.lock")).unwrap();
        fs::remove_dir(path).unwrap();
    }
}
