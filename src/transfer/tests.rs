use super::*;
use crate::remote::join;
use std::{
    fs,
    io::Read,
    path::Path,
    time::{Duration, Instant},
};

#[test]
#[ignore = "requires project-local tar fixture with a 14s unpack pause"]
fn packed_upload_resumes_after_backpressure() -> Result<()> {
    let (base, mut remote, name) = delayed_archive()?;
    let start = Instant::now();
    let mut last = None;
    let count = run(
        &mut remote,
        Transfer::Upload {
            paths: vec![base.join(&name)],
            target: "/".into(),
        },
        &Stop::default(),
        |p| last = Some(p),
    )?;
    assert!(start.elapsed() >= Duration::from_secs(14));
    assert_eq!(count, 33);
    let last = last.unwrap();
    assert_eq!(last.done, count);
    assert!(last.detail.is_none());
    let mut contents = Vec::new();
    remote
        .sftp
        .open(Path::new(&format!("/{name}/00")))?
        .read_to_end(&mut contents)?;
    assert_eq!(contents, vec![0x7a; 4 * 1024 * 1024]);
    remote.delete_tree(&join("/", &name), 0)?;
    fs::remove_dir_all(base)?;
    Ok(())
}

#[test]
#[ignore = "requires stalled tar fixture and SFTPIER_TEST_IDLE_MS=800"]
fn stalled_archive_times_out_and_can_be_cancelled() -> Result<()> {
    let (base, mut remote, name) = delayed_archive()?;
    for action in ["timeout", "cancel", "force"] {
        let stop = Stop::default();
        let mut armed = false;
        let start = Instant::now();
        let result = std::thread::scope(|scope| {
            run(
                &mut remote,
                Transfer::Upload {
                    paths: vec![base.join(&name)],
                    target: "/".into(),
                },
                &stop,
                |p| {
                    if action != "timeout" && !armed && p.phase == Phase::Archive {
                        armed = true;
                        let s = stop.clone();
                        scope.spawn(move || {
                            std::thread::sleep(Duration::from_millis(200));
                            if action == "force" {
                                s.force();
                            } else {
                                s.cancel();
                            }
                        });
                    }
                },
            )
        });
        let error = result.unwrap_err().to_string();
        assert!(
            error.contains(if action == "timeout" {
                "长时间无进展"
            } else {
                "已取消"
            }),
            "{error}"
        );
        assert!(error.contains(".partial"), "{error}");
        assert!(start.elapsed() < Duration::from_secs(5));
        remote.ensure_connected()?;
        assert!(!remote.exists(&join("/", &name))?);
    }
    fs::remove_dir_all(base)?;
    Ok(())
}

fn delayed_archive() -> Result<(PathBuf, Remote, String)> {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(".work")
        .join(crate::storage::unique_id());
    let name = format!("backpressure-{}", crate::storage::unique_id());
    let source = base.join(&name);
    fs::create_dir_all(&source)?;
    fs::write(source.join("00"), vec![0x7a; 4 * 1024 * 1024])?;
    for index in 1..32 {
        fs::write(source.join(format!("{index:02}")), [index as u8])?;
    }
    let profile = crate::config::Profile::new(
        "fixture".into(),
        "127.0.0.1".into(),
        std::env::var("SFTPIER_FIXTURE_PORT")?.parse()?,
        "fixture".into(),
        "/".into(),
        zeroize::Zeroizing::new("loopback-fixture".into()),
        None,
    )?;
    let remote = Remote::connect(&profile, &base)?;
    Ok((base, remote, name))
}

#[test]
#[ignore = "requires fixture with --no-cleanup --remove-delay 0.03"]
fn cancelling_sftp_cleanup_preserves_the_original_error() -> Result<()> {
    let (base, remote, _) = delayed_archive()?;
    let stage = join(
        "/",
        &format!(".sftpier-{}.partial", crate::storage::unique_id()),
    );
    remote.sftp.mkdir(Path::new(&stage), 0o700)?;
    for index in 0..64 {
        remote
            .exclusive(&join(&stage, &index.to_string()), 0o600)?
            .close()?;
    }
    let stop = Stop::default();
    let cause = failure("远端 tar 退出码 2。");
    let result = std::thread::scope(|scope| {
        let mut emit = |p: Progress| {
            if p.phase == Phase::Scanning {
                return;
            }
            assert_eq!(p.phase, Phase::Cleaning);
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(180));
                stop.cancel();
            });
        };
        cleanup::clean_remote(
            &remote,
            &stage,
            &stop,
            cause.as_ref(),
            &mut Reporter::new(&mut emit),
        )
    });
    let error = result.unwrap_err().to_string();
    assert!(
        error.contains("退出码 2") && error.contains("已取消") && error.contains(&stage),
        "{error}"
    );
    assert!(!remote.entries(&stage)?.0.is_empty());
    remote.delete_tree(&stage, 0)?;
    fs::remove_dir_all(base)?;
    Ok(())
}

#[test]
#[ignore = "requires project-local loopback SFTP fixture"]
fn large_directory_streaming_or_sftp_fallback() {
    let port = std::env::var("SFTPIER_FIXTURE_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let fast = std::env::var("SFTPIER_FIXTURE_TAR").as_deref() == Ok("ok");
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(".work")
        .join(crate::storage::unique_id());
    let name = format!("test '项目 {}", crate::storage::unique_id());
    let source = base.join(&name);
    let dest = base.join("download");
    fs::create_dir_all(source.join("nested")).unwrap();
    fs::create_dir_all(source.join("empty")).unwrap();
    fs::create_dir(&dest).unwrap();
    for i in 0..40 {
        fs::write(
            source.join(format!("nested/{i}.txt")),
            vec![i as u8; i * 511],
        )
        .unwrap();
    }
    let profile = crate::config::Profile::new(
        "test".into(),
        "127.0.0.1".into(),
        port,
        "fixture".into(),
        "/".into(),
        zeroize::Zeroizing::new("loopback-fixture".into()),
        None,
    )
    .unwrap();
    let mut remote = Remote::connect(&profile, &base).unwrap();
    let stop = Stop::default();
    let mut last = None;
    let upload = || Transfer::Upload {
        paths: vec![source.clone()],
        target: "/".into(),
    };
    let second = Remote::connect(&profile, &base).unwrap();
    let writing = second
        .locks()
        .unwrap()
        .tree(&join("/", &name))
        .lock()
        .unwrap();
    let blocked = run(&mut remote, upload(), &stop, |_| {}).unwrap_err();
    assert!(blocked.to_string().contains("其他窗口"));
    assert!(!remote.exists(&join("/", &name)).unwrap());
    drop(writing);
    let cancel = Stop::default();
    let error = run(&mut remote, upload(), &cancel, |p| {
        if p.bytes > 0 {
            cancel.cancel();
        }
    })
    .unwrap_err();
    assert!(error.to_string().contains("取消"), "{error}");
    assert!(!remote.exists(&join("/", &name)).unwrap());
    assert_eq!(
        run(&mut remote, upload(), &stop, |p| last = Some(p)).unwrap(),
        43
    );
    assert_eq!(last.as_ref().unwrap().phase == Phase::Archive, fast);
    assert!(run(&mut remote, upload(), &stop, |_| {}).is_err());
    let entries = remote
        .entries("/")
        .unwrap()
        .0
        .into_iter()
        .filter(|e| e.name == name)
        .collect();
    let download = Transfer::Download {
        entries,
        source: "/".into(),
        target: dest.clone(),
    };
    assert_eq!(
        run(&mut remote, download, &stop, |p| last = Some(p)).unwrap(),
        43
    );
    let last = last.unwrap();
    assert_eq!(last.phase == Phase::Archive, fast);
    assert_eq!(last.bytes, 780 * 511);
    assert!(dest.join(&name).join("empty").is_dir());
    for i in 0..40 {
        assert_eq!(
            fs::read(dest.join(&name).join(format!("nested/{i}.txt"))).unwrap(),
            vec![i as u8; i * 511]
        );
    }
    remote.delete_tree(&join("/", &name), 0).unwrap();
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn windows_removal_requires_the_marker_and_uses_literal_paths() -> Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    for path in [
        "/",
        "/D:",
        "/D:/",
        "/D:/../folder",
        "/D:/x:stream",
        "/relative",
    ] {
        assert!(exec::windows_remove_command(path, None).is_none(), "{path}");
    }
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"));
    let base = workspace.join(".work").join(crate::storage::unique_id());
    fs::create_dir_all(&base)?;
    let folder = base.join("项目 [1] O'Neil $test");
    fs::create_dir(&folder)?;
    fs::write(folder.join("child.txt"), b"data")?;
    let sibling = base.join("项目 1 O'Neil $test");
    fs::create_dir(&sibling)?;
    let marker = ".sftpier-test.check";
    let path = crate::remote::windows_path(folder.to_str().unwrap());
    let command = exec::windows_remove_command(&path, Some(marker)).unwrap();
    let run = || {
        let mut args = command.split_ascii_whitespace();
        Command::new(args.next().unwrap())
            .args(args)
            .creation_flags(0x08000000) // CREATE_NO_WINDOW
            .output()
    };
    assert_eq!(run()?.stdout, b"skip");
    assert!(folder.is_dir());
    fs::write(folder.join(marker), b"")?;
    let result = run()?;
    assert!(result.status.success(), "{result:?}");
    assert!(!folder.try_exists()?);
    fs::remove_dir(sibling)?;
    fs::remove_dir(base)?;
    Ok(())
}

#[test]
fn windows_names_cannot_escape_download_target() {
    for name in [
        "..",
        "x/y",
        "x\\y",
        "file:stream",
        "NUL.txt",
        "com¹.txt",
        "trailing.",
    ] {
        assert!(local_child(Path::new("place"), name).is_err(), "{name}");
    }
    assert_eq!(
        local_child(Path::new("place"), "项目.txt").unwrap(),
        Path::new("place").join("项目.txt")
    );
}
