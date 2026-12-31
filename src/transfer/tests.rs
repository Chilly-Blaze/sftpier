mod files;
use super::*;
use crate::remote::{failure, join};
use crate::test_support::run;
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
    let profile = crate::test_support::profile()?;
    let remote = Remote::connect(&profile, &base)?;
    Ok((base, remote, name))
}

#[test]
#[ignore = "requires project-local loopback SFTP fixture"]
fn staging_reserves_only_its_tree_and_preserves_unconfirmed_writes() -> Result<()> {
    use crate::test_support::{profile, sandbox};
    let base = sandbox()?;
    let remote = Remote::connect(&profile()?, &base)?;
    let stage = cleanup::RemoteStage::create(&remote, "/")?;
    let path = stage.path().to_owned();
    let child = join(&path, "partial.bin");
    assert!(remote.locks()?.tree(&child).try_lock()?.is_none());
    assert!(remote.locks()?.tree("/sibling").try_lock()?.is_some());
    remote.exclusive(&child, 0o600)?.close()?;

    let reason = failure("模拟传输中断");
    let error = stage.abandon(reason.as_ref(), "退出状态未确认");
    assert!(error.to_string().contains(&path));
    assert!(remote.locks()?.tree(&child).try_lock()?.is_some());
    assert!(remote.exists(&child)?);

    let next = cleanup::RemoteStage::create(&remote, "/")?;
    let next_path = next.path().to_owned();
    next.finish();
    assert!(!remote.exists(&next_path)?);
    assert!(remote.exists(&child)?);
    remote.delete_tree(&path, 0)?;
    fs::remove_dir_all(base)?;
    Ok(())
}

#[test]
#[ignore = "requires fixture with --no-cleanup --remove-delay 0.03"]
fn cancelling_sftp_cleanup_preserves_the_original_error() -> Result<()> {
    let (base, remote, _) = delayed_archive()?;
    let pending = cleanup::RemoteStage::create(&remote, "/")?;
    let stage = pending.path().to_owned();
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
        pending.rollback(&stop, cause.as_ref(), &mut Reporter::new(&mut emit))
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
    let profile = crate::test_support::profile().unwrap();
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
