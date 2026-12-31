mod groups;
use super::{
    Endpoint, HostPolicy, Login, Platform, Profile, Profiles, known_hosts,
    migration::{DATA_DIR, user_data_dir},
    secret::protect,
    store::{CONNECTIONS, VERSION},
};
use crate::storage::read_json;
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    sync::Barrier,
    thread,
};
use zeroize::Zeroizing;

fn sandbox() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(".work")
        .join(crate::storage::unique_id())
}

#[test]
fn startup_without_legacy_data_only_creates_files_on_first_write() -> io::Result<()> {
    let root = sandbox();
    let base = root.join(DATA_DIR);
    let mut profiles = Profiles::open_migrating(base.clone(), &root.join("absent"))?;
    assert!(!profiles.refresh()?);
    assert!(!base.exists());
    profiles.save(
        None,
        Profile::new(
            "sample".into(),
            Endpoint::new(
                "localhost".into(),
                22,
                "user".into(),
                Login::Key(PathBuf::new()),
                None,
            )?,
            ".".into(),
            Platform::Linux,
        )?,
    )?;
    assert!(base.join(CONNECTIONS).is_file());
    fs::remove_dir_all(root)
}

#[test]
fn key_mode_never_reuses_a_password() {
    let make = |login: Login, old: Option<&Profile>| {
        Profile::new(
            "测试".into(),
            Endpoint::new(
                "server".into(),
                22,
                "root".into(),
                login,
                old.map(|p| &p.target),
            )?,
            "/".into(),
            Platform::Linux,
        )
    };
    let password = make(Login::Password(Zeroizing::new("secret".into())), None).unwrap();
    for path in [PathBuf::new(), PathBuf::from(r"D:\用户\id_rsa")] {
        let key = make(Login::Key(path.clone()), Some(&password)).unwrap();
        let saved: Profile = serde_json::from_str(&serde_json::to_string(&key).unwrap()).unwrap();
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
        Endpoint::new(
            first.target.host.clone(),
            first.target.port,
            first.target.user.clone(),
            Zeroizing::default(),
            Some(&first.target),
        )?,
        first.path.clone(),
        first.platform,
    )?;
    profiles.save(Some(0), edited)?;
    let saved: serde_json::Value = read_json(&base.join(CONNECTIONS))?.unwrap();
    assert_eq!(saved["schema_version"], VERSION);
    assert_eq!(saved["preferences"], old["preferences"]);
    assert_eq!(saved["profiles"][0]["future"], old["profiles"][0]["future"]);
    assert_eq!(saved["profiles"][1], old["profiles"][1]);
    assert_eq!(known_hosts(&base)?, known_hosts(&legacy)?);
    let mut reopened = Profiles::open_migrating(base.clone(), &moved)?;
    assert_eq!(reopened.items(), profiles.items());
    assert_eq!(&*reopened.items()[0].target.password()?, "migration-test");
    reopened.remove(1)?;
    reopened.remove(0)?;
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
        assert!(profiles.remove(0).is_err());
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
            Endpoint::new(
                "localhost".into(),
                22,
                "user".into(),
                Zeroizing::new("round-trip-credential".into()),
                None,
            )
            .unwrap(),
            "".into(),
            Platform::Linux,
        )
        .unwrap();
        if name == "一" {
            store.save(None, p).unwrap();
        } else {
            second.save(None, p).unwrap();
        }
    }
    assert!(store.remove(0).is_err());
    assert_eq!(store.items().len(), 2);
    let content = fs::read_to_string(path.join("connections.json")).unwrap();
    assert!(!content.contains("round-trip-credential"));
    drop(store);
    let mut store = Profiles::open_at(path.clone()).unwrap();
    assert_eq!(store.items().len(), 2);
    let p = Profile::new(
        "新名称".into(),
        Endpoint::new(
            "localhost".into(),
            2222,
            "user".into(),
            Zeroizing::default(),
            Some(&store.items()[0].target),
        )
        .unwrap(),
        "/srv".into(),
        Platform::Linux,
    )
    .unwrap();
    store.save(Some(0), p).unwrap();
    store.remove(1).unwrap();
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

#[test]
fn editing_a_jump_preserves_extensions_at_each_level() -> io::Result<()> {
    let base = sandbox();
    fs::create_dir_all(&base)?;
    let path = base.join(CONNECTIONS);
    let original = serde_json::json!({
        "defaults": { "timeout": 5 },
        "profiles": [{
            "name": "old", "host": "target", "user": "user", "secret": [],
            "key_file": "", "metadata": { "order": [1,2] },
            "jumps": [{
                "host": "jump", "user": "root", "secret": [], "key_file": "",
                "metadata": { "colour": "pink" }
            }]
        }]
    });
    fs::write(&path, original.to_string())?;
    let mut profiles = Profiles::open_at(base.clone())?;
    let mut profile = profiles.items()[0].clone();
    profile.jumps[0] = Endpoint::new(
        "updated".into(),
        22,
        "root".into(),
        Login::Key(PathBuf::new()),
        Some(&profile.jumps[0]),
    )?;
    profiles.save(Some(0), profile)?;
    let saved: serde_json::Value = read_json(&path)?.unwrap();
    for pointer in [
        "/defaults",
        "/profiles/0/metadata",
        "/profiles/0/jumps/0/metadata",
    ] {
        assert_eq!(saved.pointer(pointer), original.pointer(pointer));
    }
    assert_eq!(saved["profiles"][0]["jumps"][0]["host"], "updated");
    fs::remove_dir_all(base)
}

#[test]
fn concurrent_first_use_trusts_only_one_fingerprint() -> io::Result<()> {
    let base = sandbox();
    let start = Barrier::new(2);
    let endpoint = "[fixture]:22";
    let remember = |value: &str| {
        start.wait();
        HostPolicy::Remember.check(&base, endpoint, value.into())
    };
    let (a, b) = thread::scope(|s| {
        let a = s.spawn(|| remember("a"));
        let b = remember("b");
        (a.join().unwrap(), b)
    });
    assert_ne!(a.is_ok(), b.is_ok());
    let pinned = if a.is_ok() { "a" } else { "b" };
    assert_eq!(known_hosts(&base)?[endpoint], pinned);
    HostPolicy::RequireKnown.check(&base, endpoint, pinned.into())?;
    assert!(
        HostPolicy::Probe
            .check(&base, endpoint, "different".into())
            .is_err()
    );
    assert_eq!(known_hosts(&base)?[endpoint], pinned);
    fs::remove_dir_all(base)
}

#[test]
fn concurrent_appends_merge_and_stale_replacements_are_rejected() -> io::Result<()> {
    let base = sandbox();
    let start = Barrier::new(2);
    let append = |name: &str| -> io::Result<()> {
        let mut profiles = Profiles::open_at(base.clone())?;
        let profile = Profile::new(
            name.into(),
            Endpoint::new(
                "host".into(),
                22,
                "user".into(),
                Login::Key(PathBuf::new()),
                None,
            )?,
            ".".into(),
            Platform::Linux,
        )?;
        start.wait();
        profiles.save(None, profile)
    };
    thread::scope(|s| -> io::Result<()> {
        let a = s.spawn(|| append("first"));
        append("second")?;
        a.join().unwrap()
    })?;
    let mut stale = Profiles::open_at(base.clone())?;
    let mut current = Profiles::open_at(base.clone())?;
    let mut names = current
        .items()
        .iter()
        .map(|p| p.name.as_str())
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(names, ["first", "second"]);
    current.remove(0)?;
    let original = stale.items()[0].clone();
    assert!(stale.save(Some(0), original.clone()).is_err());
    assert!(stale.save(Some(99), original).is_err());
    assert!(stale.remove(99).is_err());
    assert_eq!(stale.items(), current.items());
    assert!(!current.refresh()?);
    fs::remove_dir_all(base)
}
