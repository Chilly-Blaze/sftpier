use super::*;
use crate::{
    config::Profile,
    file_io::{Hash, digest},
    remote::join,
};
use sha2::{Digest, Sha256};
use std::io::Write;
use zeroize::Zeroizing;

#[test]
#[ignore = "requires project-local loopback SFTP fixture"]
fn unknown_files_keep_their_suffix_and_upload_changes() -> Result<()> {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(".work")
        .join(unique_id());
    fs::create_dir(&base)?;
    let profile = Profile::new(
        "shared".into(),
        "127.0.0.1".into(),
        std::env::var("SFTPIER_FIXTURE_PORT")?.parse()?,
        "fixture".into(),
        "/".into(),
        Zeroizing::new("loopback-fixture".into()),
        None,
    )?;
    let mut a = Remote::connect(&profile, &base)?;
    let b = Remote::connect(&profile, &base)?;
    let dir = join("/", &unique_id());
    a.sftp.mkdir(Path::new(&dir), 0o700)?;
    for name in ["Dockerfile", "settings.unknown", ".env"] {
        assert!(!supported(name));
        let path = join(&dir, name);
        a.exclusive(&path, 0o600)?.close()?;
        let mut edit = Editing::open_with(&a, &base, path.clone(), name.into(), |file, _| {
            assert!(
                file.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .ends_with(name.split('.').next_back().unwrap())
            );
            Ok(EditorProcess(0))
        })?;
        fs::write(&edit.file, b"edited")?;
        assert!(matches!(edit.poll(&mut a), Update::Waiting));
        edit.watch.settle();
        assert!(matches!(edit.poll(&mut a), Update::Saved(_)));
        assert_eq!(
            digest(b.sftp.open(Path::new(&path))?)?,
            Hash::from(Sha256::digest(b"edited"))
        );
        edit.clean()?;
        let cancelled = Editing::open_with(&a, &base, path.clone(), name.into(), |_, _| {
            Err(io::Error::from(io::ErrorKind::Interrupted).into())
        });
        assert!(cancelled.is_err());
        assert!(fs::read_dir(base.join("edits"))?.next().is_none());
        a.sftp.unlink(Path::new(&path))?;
    }
    a.delete_tree(&dir, 0)?;
    fs::remove_dir_all(base)?;
    Ok(())
}

#[test]
#[ignore = "requires project-local loopback SFTP fixture"]
fn concurrent_saves_publish_one_version_and_keep_the_other_copy() -> Result<()> {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(".work")
        .join(unique_id());
    fs::create_dir(&base)?;
    let profile = Profile::new(
        "shared".into(),
        "127.0.0.1".into(),
        std::env::var("SFTPIER_FIXTURE_PORT")?.parse()?,
        "fixture".into(),
        "/".into(),
        Zeroizing::new("loopback-fixture".into()),
        None,
    )?;
    let mut a = Remote::connect(&profile, &base)?;
    let mut b = Remote::connect(&profile, &base)?;
    let dir = join("/", &unique_id());
    a.sftp.mkdir(Path::new(&dir), 0o700)?;
    let path = join(&dir, "shared.txt");
    let mut file = a.exclusive(&path, 0o600)?;
    file.write_all(b"000")?;
    file.close()?;
    let prepare = |remote: &mut Remote, bytes: &[u8]| -> Result<Editing> {
        let mut edit =
            Editing::open_with(remote, &base, path.clone(), "shared.txt".into(), |_, _| {
                Ok(EditorProcess(0))
            })?;
        fs::write(&edit.file, bytes)?;
        assert!(matches!(edit.poll(remote), Update::Waiting));
        edit.watch.settle();
        Ok(edit)
    };
    let mut first = prepare(&mut a, b"111")?;
    let mut second = prepare(&mut b, b"222")?;
    let guard = a.locks()?.tree(&path).lock()?;
    assert!(matches!(second.poll(&mut b), Update::Waiting));
    drop(guard);

    let barrier = std::sync::Barrier::new(2);
    let save = |edit: &mut Editing, remote: &mut Remote| {
        barrier.wait();
        for _ in 0..100 {
            match edit.poll(remote) {
                Update::Waiting => std::thread::sleep(Duration::from_millis(20)),
                Update::Saved(_) => return true,
                Update::Conflict(_, true) => return false,
                Update::Failed(e) => panic!("{e}"),
                _ => panic!("unexpected edit state"),
            }
        }
        panic!("timed out saving concurrent edits");
    };
    let (one, two) = std::thread::scope(|scope| {
        let worker = scope.spawn(|| save(&mut first, &mut a));
        let two = save(&mut second, &mut b);
        (worker.join().unwrap(), two)
    });
    assert_ne!(one, two);
    let (saved, pending) = if one {
        (b"111", b"222")
    } else {
        (b"222", b"111")
    };
    assert_eq!(
        digest(a.sftp.open(Path::new(&path))?)?,
        Hash::from(Sha256::digest(saved))
    );
    let loser = if one { &second } else { &first };
    assert_eq!(fs::read(&loser.file)?, pending);
    assert_eq!(a.entries(&dir)?.0.len(), 1);
    a.delete_tree(&dir, 0)?;
    fs::remove_dir_all(base)?;
    Ok(())
}

#[test]
#[ignore = "requires project-local loopback SFTP fixture"]
fn edited_content_is_uploaded_conflicts_are_preserved_and_read_only_is_cleaned() {
    let port = std::env::var("SFTPIER_FIXTURE_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(".work")
        .join(format!("edit-test-{}", std::process::id()));
    fs::create_dir(&base).unwrap();
    let profile = Profile::new(
        "test".into(),
        "127.0.0.1".into(),
        port,
        "fixture".into(),
        "/".into(),
        Zeroizing::new("loopback-fixture".into()),
        None,
    )
    .unwrap();
    let mut remote = Remote::connect(&profile, &base).unwrap();
    let name = format!("editing-{}.txt", std::process::id());
    let target = join("/", &name);
    let mut file = remote.exclusive(&target, 0o600).unwrap();
    file.write_all(b"one").unwrap();
    file.close().unwrap();
    let mut edit = Editing::open_with(&remote, &base, target.clone(), name.clone(), |_, _| {
        Ok(EditorProcess(0))
    })
    .unwrap();
    remote
        .session
        .disconnect(None, "test idle edit", None)
        .unwrap();
    fs::write(&edit.file, b"two").unwrap();
    assert!(matches!(edit.poll(&mut remote), Update::Waiting));
    edit.watch.settle();
    assert!(matches!(edit.poll(&mut remote), Update::Saved(_)));
    assert_eq!(
        digest(remote.sftp.open(Path::new(&target)).unwrap()).unwrap(),
        Hash::from(Sha256::digest(b"two"))
    );
    edit.finish();
    assert!(matches!(edit.poll(&mut remote), Update::Waiting));
    edit.watch.settle();
    assert!(matches!(edit.poll(&mut remote), Update::Finished(_)));
    assert!(!edit.file.exists());
    let mut viewer = Editing::open_with(&remote, &base, target.clone(), name.clone(), |_, _| {
        Ok(EditorProcess(0))
    })
    .unwrap();
    viewer.finish();
    assert!(matches!(viewer.poll(&mut remote), Update::Waiting));
    viewer.watch.settle();
    assert!(matches!(viewer.poll(&mut remote), Update::Finished(_)));
    assert_eq!(
        digest(remote.sftp.open(Path::new(&target)).unwrap()).unwrap(),
        Hash::from(Sha256::digest(b"two"))
    );
    let mut conflict = Editing::open_with(&remote, &base, target.clone(), name, |_, _| {
        Ok(EditorProcess(0))
    })
    .unwrap();
    let mut outside = remote.sftp.create(Path::new(&target)).unwrap();
    outside.write_all(b"outside").unwrap();
    outside.close().unwrap();
    fs::write(&conflict.file, b"local").unwrap();
    assert!(matches!(conflict.poll(&mut remote), Update::Waiting));
    conflict.watch.settle();
    assert!(matches!(
        conflict.poll(&mut remote),
        Update::Conflict(_, true)
    ));
    assert!(matches!(conflict.poll(&mut remote), Update::Waiting));
    assert_eq!(fs::read(&conflict.file).unwrap(), b"local");
    assert_eq!(
        digest(remote.sftp.open(Path::new(&target)).unwrap()).unwrap(),
        Hash::from(Sha256::digest(b"outside"))
    );
    // A second writer changing the file while the dialog is open needs new consent.
    let mut outside = remote.sftp.create(Path::new(&target)).unwrap();
    outside.write_all(b"OUTSIDE").unwrap();
    outside.close().unwrap();
    conflict.resolve(None);
    assert!(matches!(
        conflict.poll(&mut remote),
        Update::Conflict(_, true)
    ));
    conflict.resolve(None);
    assert!(matches!(conflict.poll(&mut remote), Update::Saved(_)));
    let mut stamp = remote.sftp.lstat(Path::new(&target)).unwrap();
    stamp.mtime = stamp.mtime.map(|t| t - 60);
    stamp.size = None;
    stamp.perm = None;
    stamp.uid = None;
    stamp.gid = None;
    remote.sftp.setstat(Path::new(&target), stamp).unwrap();
    fs::write(&conflict.file, b"new version").unwrap();
    assert!(matches!(conflict.poll(&mut remote), Update::Waiting));
    conflict.watch.settle();
    assert!(matches!(
        conflict.poll(&mut remote),
        Update::Conflict(_, true)
    ));
    let copy = format!("copy-{}.txt", std::process::id());
    conflict.resolve(Some(copy.clone()));
    assert!(matches!(conflict.poll(&mut remote), Update::Saved(n) if n == copy));
    assert_eq!(
        digest(remote.sftp.open(Path::new(&target)).unwrap()).unwrap(),
        Hash::from(Sha256::digest(b"local"))
    );
    assert_eq!(
        digest(
            remote
                .sftp
                .open(Path::new(&conflict.recovery.remote))
                .unwrap()
        )
        .unwrap(),
        Hash::from(Sha256::digest(b"new version"))
    );
    remote
        .sftp
        .unlink(Path::new(&conflict.recovery.remote))
        .unwrap();
    remote.sftp.unlink(Path::new(&target)).unwrap();
    fs::remove_dir_all(base).unwrap();
}
