//! A transfer publishes snapshots at phase boundaries and at most every 50 ms
//! within a stream. UI labels never drive state transitions.
use serde::{Deserialize, Serialize};
use std::{
    error::Error,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Route {
    Pull,
    Push,
    Packed,
    Relay,
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    #[default]
    Scanning,
    Direct,
    Sftp(String),
    Archive,
    PackedRelay,
    Relay(String),
    Fallback,
    Cleaning,
    Refreshing,
}

#[derive(Clone, Default)]
pub(crate) struct Progress {
    pub phase: Phase,
    pub route: Option<Route>,
    pub bytes: u64,
    pub total: u64,
    pub done: usize,
    pub count: usize,
    pub detail: Option<String>,
}

impl Progress {
    pub(crate) fn complete(&mut self) {
        self.done = self.count;
        self.bytes = self.total;
    }
}

pub(super) struct Reporter<'a> {
    pub(super) state: Progress,
    emit: &'a mut dyn FnMut(Progress),
    last: Option<Instant>,
}

impl<'a> Reporter<'a> {
    pub(super) fn new(emit: &'a mut dyn FnMut(Progress)) -> Self {
        let mut reporter = Self {
            state: Progress::default(),
            emit,
            last: None,
        };
        reporter.send();
        reporter
    }

    pub(super) fn plan(&mut self, sizes: impl Iterator<Item = u64>) {
        for size in sizes {
            self.state.total = self.state.total.saturating_add(size);
            self.state.count += 1;
        }
    }

    pub(super) fn send(&mut self) {
        (self.emit)(self.state.clone());
    }

    pub(super) fn start(&mut self, phase: Phase) {
        self.state.phase = phase;
        self.last = None;
        self.send();
    }

    pub(super) fn advance(&mut self, bytes: u64, items: usize) {
        // Directory entries can consume the first timer slot. Always expose the
        // first actual bytes while a short transfer can still be cancelled.
        let first_payload = bytes > 0 && self.state.bytes == 0;
        self.state.bytes = self.state.bytes.saturating_add(bytes);
        self.state.done += items;
        if first_payload
            || self
                .last
                .is_none_or(|last| last.elapsed() >= Duration::from_millis(50))
        {
            self.send();
            self.last = Some(Instant::now());
        }
    }

    pub(super) fn fallback(&mut self, error: &dyn Error) {
        self.state.detail = Some(format!("打包传输失败：{error}"));
        self.start(Phase::Fallback);
    }

    pub(super) fn cleaning(&mut self, cause: &dyn Error) {
        let mut snapshot = self.state.clone();
        snapshot.phase = Phase::Cleaning;
        snapshot.detail = Some(cause.to_string());
        (self.emit)(snapshot);
    }

    pub(super) fn finish(&mut self, route: Route) {
        self.state.complete();
        self.state.route = Some(route);
        self.start(Phase::Refreshing);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_payload_is_visible_even_after_a_directory_event() {
        let mut events = Vec::new();
        let mut emit = |p| events.push(p);
        let mut progress = Reporter::new(&mut emit);
        progress.start(Phase::PackedRelay);
        progress.advance(0, 1);
        progress.advance(4, 0);
        let last = events.last().unwrap();
        assert_eq!(last.phase, Phase::PackedRelay);
        assert_eq!((last.bytes, last.done), (4, 1));
    }

    #[test]
    fn cleanup_does_not_mutate_the_interrupted_phase_or_previous_diagnostics() {
        let mut events = Vec::new();
        let mut emit = |p| events.push(p);
        let mut progress = Reporter::new(&mut emit);
        progress.plan([3, 7].into_iter());
        progress.start(Phase::Archive);
        progress.advance(3, 1);
        progress.cleaning(&std::io::Error::other("cleanup"));
        assert_eq!(progress.state.phase, Phase::Archive);
        assert!(progress.state.detail.is_none());
        progress.fallback(&std::io::Error::other("unpack"));
        progress.finish(Route::Relay);
        let last = events.last().unwrap();
        assert_eq!(last.phase, Phase::Refreshing);
        assert_eq!((last.bytes, last.done), (10, 2));
        assert!(last.detail.as_deref().unwrap().contains("unpack"));
        assert!(events.iter().any(|e| e.phase == Phase::Cleaning));
    }
}
