use super::Link;
use crate::{
    remote::{Remote, Result, join},
    storage::unique_id,
    transfer::{Route, Stop, Transfer, archive, run},
};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

#[test]
fn pipe_backpressure_can_be_cancelled() -> Result<()> {
    let (tx, rx) = crate::drop_target::test_pipe();
    let stop = Stop::default();
    let cancelled = std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            Link::new(tx, &stop)?
                .write_all(&vec![0; 1024 * 1024])
                .map_err(Into::into)
        });
        std::thread::sleep(Duration::from_millis(100));
        stop.cancel();
        let result: Result<()> = writer.join().unwrap();
        result
    });
    drop(rx);
    assert!(cancelled.unwrap_err().to_string().contains("已取消"));
    Ok(())
}

#[test]
#[ignore = "requires project-local loopback SFTP fixture"]
fn relay_preserves_mixed_selection_and_rolls_back_cancellation() -> Result<()> {
    check_relay(0)?;
    check_relay(archive::MIN_FILES - 2)
}

fn check_relay(extra: usize) -> Result<()> {
    let packed = extra > 0 && std::env::var("SFTPIER_FIXTURE_TAR").as_deref() == Ok("ok");
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(".work")
        .join(unique_id());
    fs::create_dir(&base)?;
    let profile = crate::config::Profile::new(
        "peer".into(),
        "127.0.0.1".into(),
        std::env::var("SFTPIER_FIXTURE_PORT")?.parse()?,
        "fixture".into(),
        "/".into(),
        zeroize::Zeroizing::new("loopback-fixture".into()),
        None,
    )?;
    let mut reader = Remote::connect(&profile, &base)?;
    let mut writer = Remote::connect(&profile, &base)?;
    let source = join("/", &unique_id());
    let target = join("/", &unique_id());
    for path in [
        &source,
        &target,
        &join(&source, "项目"),
        &join(&source, "项目/空"),
    ] {
        reader.sftp.mkdir(Path::new(path), 0o700)?;
    }
    let data = vec![0x5a; 512 * 1024];
    for name in ["项目/nested", "file.bin"] {
        let mut input = reader.exclusive(&join(&source, name), 0o600)?;
        input.write_all(&data)?;
        input.close()?;
    }
    for i in 0..extra {
        let mut input = reader.exclusive(&join(&source, &format!("项目/{i}")), 0o600)?;
        input.write_all(&vec![i as u8; i * 511])?;
        input.close()?;
    }
    for attempt in 0..3 {
        let (tx, rx) = crate::drop_target::test_pipe();
        let send = Transfer::Send {
            pipe: tx,
            source: source.clone(),
            names: vec!["项目".into(), "file.bin".into()],
        };
        let receive = Transfer::Receive {
            pipe: rx,
            target: target.clone(),
        };
        let stop = Stop::default();
        let mut route = None;
        let (sent, received) = std::thread::scope(|scope| {
            let worker = scope.spawn(|| run(&mut reader, send, &Stop::default(), |_| {}));
            let received = run(&mut writer, receive, &stop, |p| {
                route = p.route;
                if attempt == 0 && p.bytes > 0 {
                    stop.cancel();
                }
            });
            (worker.join().unwrap(), received)
        });
        match attempt {
            0 => {
                assert!(received.unwrap_err().to_string().contains("已取消"));
                assert!(writer.entries(&target)?.0.is_empty());
            }
            1 => {
                assert_eq!(received?, 4 + extra);
                assert_eq!(sent?, 4 + extra);
                let expected = if packed { Route::Packed } else { Route::Relay };
                assert_eq!(route, Some(expected));
                assert_eq!(writer.entries(&target)?.0.len(), 2);
            }
            _ => assert!(received.unwrap_err().to_string().contains("已存在")),
        }
    }
    assert!(writer.exists(&join(&target, "项目/空"))?);
    for i in 0..extra {
        let path = join(&target, &format!("项目/{i}"));
        let mut content = Vec::new();
        writer
            .sftp
            .open(Path::new(&path))?
            .read_to_end(&mut content)?;
        assert_eq!(content, vec![i as u8; i * 511]);
    }
    for name in ["项目/nested", "file.bin"] {
        let mut content = Vec::new();
        writer
            .sftp
            .open(Path::new(&join(&target, name)))?
            .read_to_end(&mut content)?;
        assert_eq!(content, data);
    }
    writer.delete_tree(&target, 0)?;
    reader.delete_tree(&source, 0)?;
    fs::remove_dir_all(base)?;
    Ok(())
}
