//! Exercise the same channel pair as the window, without constructing controls.
use super::*;
use crate::{
    remote::Result,
    test_support::{profile, sandbox},
};
use std::{fs, sync::mpsc::RecvTimeoutError, time::Duration};

#[test]
#[ignore = "requires project-local loopback SFTP fixture"]
fn upload_decisions_do_not_complete_requests_or_close_the_session() -> Result<()> {
    let base = sandbox()?;
    let Worker {
        commands, events, ..
    } = Worker::connect(profile()?, base.clone());
    let timeout = Duration::from_secs(15);
    let Event::Completed(Completion::Ready(dir, monitor)) = events.recv_timeout(timeout)? else {
        panic!("session did not open");
    };
    // Wait for the independent monitor to finish its initial host check.
    monitor.updates.recv_timeout(timeout)?;
    drop(monitor);
    let path = base.join("README.txt");
    fs::write(&path, "cancelled local upload")?;
    commands
        .send(Command::Request(Request::Transfer {
            current: dir.path.clone(),
            transfer: Transfer::Upload {
                paths: vec![path],
                target: dir.path,
            },
            stop: Stop::default(),
        }))
        .unwrap();
    assert!(matches!(
        events.recv_timeout(timeout)?,
        Event::Progress(Progress {
            phase: crate::transfer::Phase::Scanning,
            ..
        })
    ));
    let Event::UploadConflict {
        name,
        overwrite,
        reply,
        ..
    } = events.recv_timeout(timeout)?
    else {
        panic!("missing upload decision");
    };
    assert_eq!(name, "README.txt");
    assert!(overwrite);
    assert!(matches!(events.try_recv(), Err(mpsc::TryRecvError::Empty)));
    reply.send(CollisionChoice::Cancel).unwrap();
    assert!(matches!(
        events.recv_timeout(timeout)?,
        Event::Completed(Completion::TransferFailed(FailureKind::Cancelled, _))
    ));
    commands
        .send(Command::Request(Request::Browse("/".into())))
        .unwrap();
    assert!(matches!(
        events.recv_timeout(timeout)?,
        Event::Completed(Completion::Browsed(_))
    ));
    drop(commands);
    assert!(matches!(
        events.recv_timeout(timeout),
        Err(RecvTimeoutError::Disconnected)
    ));
    fs::remove_dir_all(base)?;
    Ok(())
}
