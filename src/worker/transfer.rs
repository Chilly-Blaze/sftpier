//! Adapt progress and synchronous collision decisions to the window channel.
use super::{Completion, Event};
use crate::{
    remote::{Remote, Result, failure},
    transfer::{self, Collision, CollisionChoice, Stop, Transfer},
};
use std::{
    sync::mpsc::{self, RecvTimeoutError, Sender},
    time::Duration,
};

pub(super) fn run(
    remote: &mut Remote,
    outbox: &Sender<Event>,
    current: &str,
    transfer: Transfer,
    stop: &Stop,
) -> Completion {
    let result = transfer::run(
        remote,
        transfer,
        stop,
        |progress| {
            let _ = outbox.send(Event::Progress(progress));
        },
        &mut |collision| upload_conflict(outbox, collision, stop),
    );
    match result {
        Ok(count) => Completion::Transferred {
            count,
            directory: if stop.cancelled() {
                None
            } else {
                remote.browse(current).ok()
            },
        },
        Err(e) => Completion::TransferFailed(transfer::classify(e.as_ref(), stop), e.to_string()),
    }
}

fn upload_conflict(
    events: &Sender<Event>,
    collision: Collision,
    stop: &Stop,
) -> Result<CollisionChoice> {
    let (reply, answer) = mpsc::channel();
    events
        .send(Event::UploadConflict {
            name: collision.name.into(),
            overwrite: collision.overwrite,
            directory: collision.directory,
            reply,
        })
        .map_err(|_| failure("传输已取消。"))?;
    loop {
        stop.check()?;
        match answer.recv_timeout(Duration::from_millis(100)) {
            Ok(choice) => return Ok(choice),
            Err(RecvTimeoutError::Disconnected) => return Err(failure("传输已取消。")),
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn closing_the_ui_or_cancelling_releases_a_waiting_upload() {
        for cancelled in [false, true] {
            let (tx, rx) = mpsc::channel();
            let stop = Stop::default();
            thread::scope(|scope| {
                let reply = scope.spawn(|| {
                    upload_conflict(
                        &tx,
                        Collision {
                            name: "file",
                            overwrite: true,
                            directory: false,
                        },
                        &stop,
                    )
                });
                let event = rx.recv_timeout(Duration::from_secs(2)).unwrap();
                assert!(matches!(
                    event,
                    Event::UploadConflict {
                        overwrite: true,
                        ..
                    }
                ));
                if cancelled {
                    stop.cancel();
                } else {
                    drop(event);
                }
                assert!(reply.join().unwrap().is_err());
            });
        }
    }
}
