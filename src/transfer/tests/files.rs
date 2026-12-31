use crate::{
    remote::{Remote, Result, join},
    test_support::{profile, run, sandbox},
    transfer::{self, Stop, Transfer},
};
use std::{fs, path::Path};

#[test]
#[ignore = "requires project-local loopback SFTP fixture"]
fn upload_collision_cancel_rename_overwrite_and_stale_approval() -> Result<()> {
    use crate::transfer::CollisionChoice::*;
    use std::io::{Read, Write};
    let base = sandbox()?;
    let profile = profile()?;
    let mut remote = Remote::connect(&profile, &base)?;
    let other = Remote::connect(&profile, &base)?;
    let target = join("/", &crate::storage::unique_id());
    let local = base.join("file");
    fs::write(&local, b"new")?;
    other.sftp.mkdir(Path::new(&target), 0o700)?;
    let original = join(&target, "file");
    let set = |bytes: &[u8]| -> Result<()> {
        let mut file = other.sftp.create(Path::new(&original))?;
        file.write_all(bytes)?;
        file.close()?;
        Ok(())
    };
    let read = |name| -> Result<Vec<u8>> {
        let mut data = Vec::new();
        other
            .sftp
            .open(Path::new(&join(&target, name)))?
            .read_to_end(&mut data)?;
        Ok(data)
    };
    set(b"old")?;
    let mut upload = |choice, concurrent: bool, cancel: bool| -> Result<usize> {
        let op = Transfer::Upload {
            paths: vec![local.clone()],
            target: target.clone(),
        };
        let stop = Stop::default();
        let mut choice = Some(choice);
        transfer::run(
            &mut remote,
            op,
            &stop,
            |p| {
                if cancel && p.count > 0 {
                    stop.cancel();
                }
            },
            &mut |collision| {
                assert_eq!(collision.name, "file");
                assert!(collision.overwrite);
                if concurrent {
                    set(b"ext")?;
                }
                Ok(choice.take().unwrap())
            },
        )
    };
    assert!(
        upload(Cancel, false, false)
            .unwrap_err()
            .to_string()
            .contains("取消")
    );
    assert_eq!(upload(Rename("copy".into()), false, false)?, 1);
    assert_eq!(read("file")?, b"old");
    assert_eq!(read("copy")?, b"new");
    assert!(
        upload(Overwrite, true, false)
            .unwrap_err()
            .to_string()
            .contains("已变化")
    );
    assert!(
        upload(Overwrite, false, true)
            .unwrap_err()
            .to_string()
            .contains("取消")
    );
    assert_eq!(read("file")?, b"ext");
    assert_eq!(upload(Overwrite, false, false)?, 1);
    assert_eq!(read("file")?, b"new");
    assert_eq!(other.entries(&target)?.0.len(), 2);
    other.delete_tree(&target, 0)?;
    fs::remove_dir_all(base)?;
    Ok(())
}

#[test]
#[ignore = "requires project-local loopback SFTP fixture"]
fn mixed_roots_round_trip_and_never_overwrite_local_files() -> Result<()> {
    let path = sandbox()?;
    let profile = profile()?;
    let mut remote = Remote::connect(&profile, &path)?;
    let upload_name = format!("本地项目-{}", std::process::id());
    let separate_name = format!("single-{}.txt", std::process::id());
    let separate = path.join(&separate_name);
    fs::write(&separate, b"second file").unwrap();
    let remote_target = "/项目";
    let send = path.join(&upload_name);
    fs::create_dir(&send).unwrap();
    fs::write(send.join("upload.txt"), b"nested transfer").unwrap();
    let stop = Stop::default();
    let mut last = None;
    assert_eq!(
        run(
            &mut remote,
            Transfer::Upload {
                paths: vec![send, separate],
                target: remote_target.into()
            },
            &stop,
            |p| last = Some(p)
        )
        .unwrap(),
        3
    );
    assert_eq!(last.unwrap().bytes, 26);
    let save = path.join("download");
    fs::create_dir(&save).unwrap();
    let entries = remote
        .browse(remote_target)
        .unwrap()
        .entries
        .into_iter()
        .filter(|entry| {
            [upload_name.as_str(), separate_name.as_str()].contains(&entry.name.as_str())
        })
        .collect::<Vec<_>>();
    assert_eq!(
        run(
            &mut remote,
            Transfer::Download {
                entries: entries.clone(),
                source: remote_target.into(),
                target: save.clone()
            },
            &stop,
            |_| {}
        )
        .unwrap(),
        3
    );
    assert_eq!(
        fs::read(save.join(&upload_name).join("upload.txt")).unwrap(),
        b"nested transfer"
    );
    assert_eq!(fs::read(save.join(&separate_name)).unwrap(), b"second file");
    assert!(
        run(
            &mut remote,
            Transfer::Download {
                entries,
                source: remote_target.into(),
                target: save
            },
            &stop,
            |_| {}
        )
        .is_err()
    );
    remote
        .sftp
        .unlink(Path::new(&format!(
            "{remote_target}/{upload_name}/upload.txt"
        )))
        .unwrap();
    remote
        .sftp
        .rmdir(Path::new(&join(remote_target, &upload_name)))
        .unwrap();
    remote
        .sftp
        .unlink(Path::new(&join(remote_target, &separate_name)))
        .unwrap();
    fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
#[ignore = "requires project-local loopback SFTP fixture"]
fn cancelled_download_removes_partial_local_files() -> Result<()> {
    let path = sandbox()?;
    let profile = profile()?;
    let mut remote = Remote::connect(&profile, &path)?;
    let target = path.join("cancelled");
    fs::create_dir(&target).unwrap();
    let entries = remote
        .browse("/")
        .unwrap()
        .entries
        .into_iter()
        .filter(|entry| entry.name == "archive.bin")
        .collect();
    let cancel = Stop::default();
    let cancelled = run(
        &mut remote,
        Transfer::Download {
            entries,
            source: "/".into(),
            target: target.clone(),
        },
        &cancel,
        |progress| {
            if progress.bytes > 0 {
                cancel.cancel();
            }
        },
    );
    assert!(cancelled.unwrap_err().to_string().contains("取消"));
    assert_eq!(fs::read_dir(target).unwrap().count(), 0);

    fs::remove_dir_all(path)?;
    Ok(())
}
