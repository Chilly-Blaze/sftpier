use super::*;
use crate::{
    config::Endpoint,
    test_support::{profile, sandbox},
};
use std::{fs, path::Path};
use zeroize::Zeroizing;

#[test]
#[ignore = "requires project-local SFTP fixture with --jump"]
fn two_jump_login_transfer_and_reconnect() -> Result<()> {
    use crate::config::Login;
    use std::io::{Read, Write};
    let base = sandbox()?;
    let password = || Zeroizing::new("loopback-fixture".to_string());
    let mut profile = Profile::new(
        "跳板".into(),
        Endpoint::new(
            "target.internal".into(),
            2200,
            "fixture".into(),
            password(),
            None,
        )?,
        "/".into(),
        Platform::Linux,
    )?;
    profile.jumps = vec![
        Endpoint::new(
            "127.0.0.1".into(),
            std::env::var("SFTPIER_FIXTURE_PORT")?.parse()?,
            "fixture".into(),
            password(),
            None,
        )?,
        Endpoint::new(
            "jump.internal".into(),
            2222,
            "fixture".into(),
            Login::Key(std::env::var("SFTPIER_FIXTURE_KEY")?.into()),
            None,
        )?,
    ];
    let json = serde_json::to_string(&profile)?;
    assert!(!json.contains("loopback-fixture"));
    assert_eq!(profile, serde_json::from_str(&json)?);
    probe(&profile, &base)?;
    assert!(crate::config::known_hosts(&base)?.is_empty());
    let mut remote = Remote::connect(&profile, &base)?;
    let mut pins = crate::config::known_hosts(&base)?;
    assert_eq!(pins.len(), 3);
    let path = Path::new("/jump-transfer.bin");
    let payload = (0..=255u8)
        .cycle()
        .take(3 * 1024 * 1024)
        .collect::<Vec<_>>();
    let mut file = remote.sftp.create(path)?;
    file.write_all(&payload)?;
    file.close()?;
    remote.interrupt();
    remote.ensure_connected()?;
    let mut copy = Vec::new();
    remote.sftp.open(path)?.read_to_end(&mut copy)?;
    assert_eq!(copy.len(), payload.len());
    assert!(copy == payload);
    remote.sftp.unlink(path)?;
    let mut denied = profile.clone();
    denied.target.port = 2201;
    assert!(
        probe(&denied, &base)
            .unwrap_err()
            .to_string()
            .contains("第 2 跳")
    );
    let (_, pin) = pins
        .iter_mut()
        .find(|(name, _)| name.ends_with("[jump.internal]:2222"))
        .unwrap();
    *pin = "SHA256:changed".into();
    crate::storage::atomic_json(&base.join("known-hosts.json"), &pins)?;
    let err = probe(&profile, &base).unwrap_err().to_string();
    assert!(err.contains("第 2 跳") && err.contains("已变更"));
    fs::remove_dir_all(base)?;
    Ok(())
}

#[test]
#[ignore = "requires project-local loopback SFTP fixture"]
fn key_login_and_reconnect() -> Result<()> {
    let base = sandbox()?;
    let mut profile = crate::test_support::login(crate::config::Login::Key(
        std::env::var("SFTPIER_FIXTURE_KEY")?.into(),
    ))?;
    probe(&profile, &base)?;
    assert!(!base.join("known-hosts.json").exists());
    profile.path = "/missing-directory".into();
    assert!(
        probe(&profile, &base)
            .unwrap_err()
            .to_string()
            .contains("远程路径")
    );
    profile.path = "/".into();
    let mut remote = Remote::connect(&profile, &base)?;
    remote.interrupt();
    remote.ensure_connected()?;
    assert_eq!(remote.browse("/")?.path, "/");
    let fixture = PathBuf::from(std::env::var("SFTPIER_FIXTURE_KEY")?);
    for name in [
        "pkcs8.pem",
        "id_rsa",
        "id_ed25519",
        "id_ecdsa",
        "id_ecdsa384",
        "id_ecdsa521",
    ] {
        let path = base.join(format!("测试 密钥 {name}"));
        std::fs::copy(fixture.with_file_name(name), &path)?;
        profile.target.key_file = Some(path);
        probe(&profile, &base).map_err(|e| failure(format!("{name}: {e}")))?;
    }
    profile.target.key_file = Some(base.join("missing.pem"));
    assert!(Remote::connect(&profile, &base).is_err());
    fs::remove_dir_all(base)?;
    Ok(())
}

#[test]
#[ignore = "requires project-local loopback SFTP fixture"]
fn password_login_browse_and_reject_changed_host_key() {
    let path = sandbox().unwrap();
    let profile = profile().unwrap();
    let port = profile.target.port;
    let mut remote = Remote::connect(&profile, &path).unwrap();
    remote.session.keepalive_send().unwrap();
    remote
        .session
        .disconnect(None, "test idle disconnect", None)
        .unwrap();
    remote.ensure_connected().unwrap();
    let dir = remote.browse("/").unwrap();
    assert_eq!(dir.path, "/");
    assert!(
        dir.entries
            .iter()
            .any(|entry| entry.dir() && entry.name == "项目")
    );
    assert!(
        dir.entries
            .iter()
            .any(|entry| entry.file() && entry.name == "README.txt")
    );
    let invalid = Profile::new(
        "测试".into(),
        Endpoint::new(
            "127.0.0.1".into(),
            port,
            "fixture".into(),
            Zeroizing::new("wrong-fixture-password".into()),
            None,
        )
        .unwrap(),
        "/".into(),
        Platform::Linux,
    )
    .unwrap();
    assert!(
        Remote::connect(&invalid, &path)
            .err()
            .unwrap()
            .to_string()
            .contains("认证失败")
    );
    assert!(
        probe(&invalid, &path)
            .unwrap_err()
            .to_string()
            .contains("认证失败")
    );
    let known = path.join("known-hosts.json");
    let original = fs::read_to_string(&known).unwrap();
    assert!(original.contains("SHA256:"));
    fs::write(
        &known,
        format!("{{\"[127.0.0.1]:{port}\":\"SHA256:untrusted\"}}"),
    )
    .unwrap();
    assert!(
        Remote::connect(&profile, &path)
            .err()
            .unwrap()
            .to_string()
            .contains("已变更")
    );
    assert!(
        probe(&profile, &path)
            .unwrap_err()
            .to_string()
            .contains("已变更")
    );
    fs::remove_file(known).unwrap();
    fs::remove_dir_all(path).unwrap();
}

#[test]
#[ignore = "requires project-local loopback SFTP fixture"]
fn mutations_lock_ancestors_and_preserve_copied_content() -> Result<()> {
    let path = sandbox()?;
    let profile = profile()?;
    let mut remote = Remote::connect(&profile, &path)?;
    let test_dir = format!("/mutation-{}", std::process::id());
    remote.sftp.mkdir(Path::new(&test_dir), 0o700).unwrap();
    let create = |name: &str, kind| Mutation::Create {
        name: name.into(),
        kind,
    };
    let created = remote.mutate(&test_dir, create("新建.txt", NewEntry::File))?;
    assert_eq!(created.0, "新建.txt");
    let other = Remote::connect(&profile, &path).unwrap();
    let writing = other
        .locks()
        .unwrap()
        .tree(&join(&test_dir, "新建.txt"))
        .lock()
        .unwrap();
    let folder = test_dir.trim_start_matches('/');
    for action in [
        Mutation::Rename {
            from: folder.into(),
            to: format!("{folder}-new"),
        },
        Mutation::Delete(vec![folder.into()]),
    ] {
        let error = remote.mutate("/", action).unwrap_err();
        assert!(error.to_string().contains("其他窗口"));
    }
    drop(writing);
    let parent = other.locks()?.tree(&test_dir).lock()?;
    let error = remote
        .mutate(&test_dir, create("旧目录", NewEntry::Folder))
        .unwrap_err();
    assert!(error.to_string().contains("其他窗口"));
    drop(parent);
    assert_eq!(
        remote
            .mutate(&test_dir, create("旧目录", NewEntry::Folder))?
            .0,
        "旧目录"
    );
    assert!(
        remote
            .browse(&test_dir)?
            .entries
            .iter()
            .any(|e| e.dir() && e.name == "旧目录")
    );
    for name in ["新建.txt", "旧目录", "..", "a/b"] {
        for kind in [NewEntry::File, NewEntry::Folder] {
            assert!(remote.mutate(&test_dir, create(name, kind)).is_err());
        }
    }
    remote
        .mutate(
            &test_dir,
            Mutation::Rename {
                from: "旧目录".into(),
                to: "新目录".into(),
            },
        )
        .unwrap();
    assert!(
        remote
            .mutate(
                &test_dir,
                Mutation::Rename {
                    from: "新目录".into(),
                    to: "新建.txt".into()
                }
            )
            .is_err()
    );
    let mut nested = remote
        .exclusive(&join(&test_dir, "新目录/child.txt"), 0o600)
        .unwrap();
    use std::io::{Read, Write};
    nested.write_all("内容".as_bytes()).unwrap();
    nested.close().unwrap();
    for name in ["新目录_copy", "新目录_copy_2"] {
        assert_eq!(
            remote
                .mutate(&test_dir, Mutation::Copy("新目录".into()))
                .unwrap()
                .0,
            name
        );
        let mut output = String::new();
        let folder = join(&test_dir, name);
        let child = join(&folder, "child.txt");
        remote
            .sftp
            .open(Path::new(&child))
            .unwrap()
            .read_to_string(&mut output)
            .unwrap();
        assert_eq!(output, "内容");
        remote.sftp.unlink(Path::new(&child)).unwrap();
        remote.sftp.rmdir(Path::new(&folder)).unwrap();
        if name == "新目录_copy" {
            remote.sftp.mkdir(Path::new(&folder), 0o700).unwrap();
        }
    }
    assert_eq!(
        remote
            .mutate(&test_dir, Mutation::Copy("新建.txt".into()))
            .unwrap()
            .0,
        "新建_copy.txt"
    );
    assert!(
        remote
            .mutate(&test_dir, Mutation::Delete(vec!["..".into()]))
            .is_err()
    );
    remote
        .mutate(
            &test_dir,
            Mutation::Delete(
                // A selected entry may already be gone when the worker reaches it.
                [
                    "新建.txt",
                    "已被移走.txt",
                    "新建_copy.txt",
                    "新目录",
                    "新目录_copy",
                ]
                .into_iter()
                .map(String::from)
                .collect(),
            ),
        )
        .unwrap();
    assert!(remote.browse(&test_dir).unwrap().entries.is_empty());
    remote.sftp.rmdir(Path::new(&test_dir)).unwrap();
    fs::remove_dir_all(path)?;
    Ok(())
}
