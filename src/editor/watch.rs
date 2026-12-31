//! Detect stable saves and closing editors independently of network retries.
use super::shell::{EditorProcess, editor_window};
use crate::file_io::{Hash, digest};
use std::{
    fs::{File, OpenOptions},
    io,
    os::windows::fs::OpenOptionsExt,
    path::Path,
    time::{Duration, Instant, SystemTime},
};

pub(super) const SETTLE: Duration = Duration::from_millis(650);
const STARTUP: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Revision {
    modified: SystemTime,
    len: u64,
    pub hash: Hash,
}

impl Revision {
    pub(super) fn from_file(file: &File, hash: Hash) -> io::Result<Self> {
        let meta = file.metadata()?;
        Ok(Self {
            modified: meta.modified()?,
            len: meta.len(),
            hash,
        })
    }

    fn read(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let hash = digest(&mut file)?;
        Self::from_file(&file, hash)
    }
}

pub(super) enum Observation {
    Waiting,
    Changed(Revision),
    Unchanged,
    Closed,
}

pub(super) struct Watch {
    process: EditorProcess,
    marker: String,
    start: Instant,
    last: Revision,
    candidate: Option<(Revision, Instant)>,
    changed_at: Instant,
    was_locked: bool,
    saw_window: bool,
    closed_at: Option<Instant>,
    pub finish: bool,
}

impl Watch {
    pub(super) fn new(process: EditorProcess, marker: String, last: Revision) -> Self {
        let now = Instant::now();
        Self {
            process,
            marker,
            start: now,
            last,
            candidate: None,
            changed_at: now,
            was_locked: false,
            saw_window: false,
            closed_at: None,
            finish: false,
        }
    }

    pub(super) fn baseline(&self) -> Hash {
        self.last.hash
    }

    pub(super) fn accept(&mut self, revision: Revision) {
        self.last = revision;
        self.candidate = None;
    }

    pub(super) fn observe(&mut self, file: &Path) -> io::Result<Observation> {
        let now = Instant::now();
        let window = editor_window(&self.marker);
        self.saw_window |= window;
        let unoccupied = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(file)
            .is_ok();
        self.was_locked |= !unoccupied;
        let current = match Revision::read(file) {
            Ok(current) => current,
            Err(e) if !unoccupied && matches!(e.raw_os_error(), Some(2 | 5 | 32 | 33)) => {
                self.candidate = None;
                self.closed_at = None;
                return Ok(Observation::Waiting);
            }
            Err(e) => return Err(e),
        };
        if current != self.last && !self.candidate.is_some_and(|(r, _)| r == current) {
            self.changed_at = now;
            self.candidate = Some((current, now));
        }
        if current.hash != self.last.hash {
            return Ok(
                if self
                    .candidate
                    .is_some_and(|(_, at)| now.duration_since(at) >= SETTLE)
                {
                    Observation::Changed(current)
                } else {
                    Observation::Waiting
                },
            );
        }
        self.accept(current);
        Ok(if self.closed(now, window, unoccupied) {
            Observation::Closed
        } else {
            Observation::Unchanged
        })
    }

    fn closed(&mut self, now: Instant, window: bool, unoccupied: bool) -> bool {
        // Shared-process editors can close a tab without exiting the process.
        let tracked_closed = if self.saw_window {
            !window
        } else {
            self.process
                .running()
                .map_or(self.was_locked, |running| !running)
        };
        if !unoccupied
            || (!self.finish && (!tracked_closed || now.duration_since(self.start) < STARTUP))
        {
            self.closed_at = None;
            return false;
        }
        let ready = *self.closed_at.get_or_insert(now);
        now.duration_since(ready) >= SETTLE && now.duration_since(self.changed_at) >= SETTLE
    }

    #[cfg(test)]
    pub(super) fn settle(&mut self) {
        self.changed_at -= SETTLE;
        if let Some((_, at)) = &mut self.candidate {
            *at -= SETTLE;
        }
        if let Some(at) = &mut self.closed_at {
            *at -= SETTLE;
        }
    }
}
