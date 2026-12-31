//! Cancellation is an outcome, not a substring of a remote path or diagnostic.
use super::Stop;
use std::{error::Error, fmt, io};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FailureKind {
    Failed,
    Cancelled,
    CancelledWithLeftovers,
}

#[derive(Debug)]
enum Issue {
    Cancelled,
    PeerClosed,
    Leftovers(String),
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Cancelled => "传输已取消。",
            Self::PeerClosed => "另一窗口已中止传输。",
            Self::Leftovers(message) => message,
        })
    }
}

impl Error for Issue {}

type Cause = Box<dyn Error + Send + Sync>;

pub(super) fn cancelled() -> Cause {
    Issue::Cancelled.into()
}

pub(super) fn peer_closed() -> io::Error {
    io::Error::other(Issue::PeerClosed)
}

pub(super) fn leftovers(message: String) -> Cause {
    Issue::Leftovers(message).into()
}

pub(super) fn forced(error: Cause) -> Cause {
    // Prefix the diagnostic once without discarding the cleanup outcome.
    let detail = error.to_string();
    if detail.starts_with("传输已取消。") {
        return error;
    }
    let message = format!("传输已取消。\n{detail}");
    if matches!(error.downcast_ref::<Issue>(), Some(Issue::Leftovers(_))) {
        leftovers(message)
    } else {
        crate::remote::failure(message)
    }
}

pub(crate) fn classify(error: &(dyn Error + 'static), stop: &Stop) -> FailureKind {
    let issue = error.downcast_ref::<Issue>().or_else(|| {
        error
            .downcast_ref::<io::Error>()?
            .get_ref()?
            .downcast_ref::<Issue>()
    });
    match issue {
        Some(Issue::Leftovers(_)) if stop.cancelled() => FailureKind::CancelledWithLeftovers,
        Some(Issue::Cancelled | Issue::PeerClosed) => FailureKind::Cancelled,
        _ if stop.cancelled() => FailureKind::Cancelled,
        _ => FailureKind::Failed,
    }
}

#[test]
fn localized_paths_do_not_classify_transfer_failures() {
    let stop = Stop::default();
    let error = io::Error::other("/已取消/暂存/未能清理.txt");
    assert_eq!(classify(&error, &stop), FailureKind::Failed);
    assert_eq!(classify(&peer_closed(), &stop), FailureKind::Cancelled);
    assert_eq!(
        classify(cancelled().as_ref(), &stop),
        FailureKind::Cancelled
    );
    let error = leftovers("stage".into());
    assert_eq!(classify(error.as_ref(), &stop), FailureKind::Failed);
    stop.force();
    let error = forced(error);
    assert_eq!(
        classify(error.as_ref(), &stop),
        FailureKind::CancelledWithLeftovers
    );
}
