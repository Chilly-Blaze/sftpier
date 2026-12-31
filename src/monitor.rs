//! One independent SSH session per monitor. A reconnect starts a new CPU
//! baseline so counters from different sessions are never compared.
mod probe;
mod sample;

use crate::{
    config::{Platform, Profile},
    remote::{HostPolicy, Result, authenticated_session, failure},
};
pub(crate) use sample::{Sample, Usage};
use ssh2::Session;
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::Duration,
};

const INTERVAL: Duration = Duration::from_secs(5);
const RETRY: Duration = Duration::from_secs(15);
const WARMUP: Duration = Duration::from_secs(1);

pub(crate) enum Status {
    Collecting,
    Unavailable,
    Ready(Sample),
}

pub struct Monitor {
    pub(crate) updates: Receiver<Status>,
    _stop: Sender<()>,
}

impl Monitor {
    pub fn start(profile: Profile, base: PathBuf, platform: Platform) -> Self {
        let (send, updates) = mpsc::channel();
        let (stop, stopped) = mpsc::channel();
        thread::spawn(move || {
            let mut sampler = Sampler::new(platform);
            loop {
                let (status, interval) = sampler.tick(&profile, &base);
                if send.send(status).is_err()
                    || !matches!(
                        stopped.recv_timeout(interval),
                        Err(RecvTimeoutError::Timeout)
                    )
                {
                    return;
                }
            }
        });
        Self {
            updates,
            _stop: stop,
        }
    }
}

struct Sampler {
    platform: Platform,
    command: String,
    source: Option<Source>,
}

struct Source {
    session: Session,
    cpu: Option<sample::Counters>,
}

impl Sampler {
    fn new(platform: Platform) -> Self {
        Self {
            platform,
            command: probe::command(platform),
            source: None,
        }
    }

    fn tick(&mut self, profile: &Profile, base: &Path) -> (Status, Duration) {
        match self.poll(profile, base) {
            Ok((sample, interval)) => (Status::Ready(sample), interval),
            Err(_) => {
                self.source = None;
                (Status::Unavailable, RETRY)
            }
        }
    }

    fn poll(&mut self, profile: &Profile, base: &Path) -> Result<(Sample, Duration)> {
        let source = match &mut self.source {
            Some(source) => source,
            None => self.source.insert(Source {
                session: authenticated_session(profile, base, 10_000, HostPolicy::RequireKnown)?,
                cpu: None,
            }),
        };
        let bytes = probe::collect(&source.session, &self.command)?;
        let sample = sample::parse(
            &String::from_utf8_lossy(&bytes),
            self.platform,
            &mut source.cpu,
        )
        .ok_or_else(|| failure("远程主机未返回监控数据。"))?;
        let delay = if source.cpu.is_some() && sample.cpu.is_none() {
            WARMUP
        } else {
            INTERVAL
        };
        Ok((sample, delay))
    }
}

#[test]
#[ignore = "requires project-local SFTP fixture with --monitor"]
fn reconnect_requires_a_known_host_and_resets_the_sampling_interval() -> Result<()> {
    use crate::{
        remote::Remote,
        test_support::{profile, sandbox},
    };
    let profile = profile()?;
    let base = sandbox()?;
    let mut sampler = Sampler::new(Platform::Linux);
    assert!(matches!(
        sampler.tick(&profile, &base),
        (Status::Unavailable, RETRY)
    ));
    assert!(!base.join("known-hosts.json").try_exists()?);
    drop(Remote::connect(&profile, &base)?);
    let warmup = |sampler: &mut Sampler| {
        let (status, delay) = sampler.tick(&profile, &base);
        assert!(matches!(status, Status::Ready(Sample { cpu: None, .. })));
        assert_eq!(delay, WARMUP);
    };
    warmup(&mut sampler);
    assert!(matches!(
        sampler.tick(&profile, &base),
        (Status::Ready(Sample { cpu: Some(25), .. }), INTERVAL)
    ));
    sampler
        .source
        .as_ref()
        .unwrap()
        .session
        .disconnect(None, "test", None)?;
    assert!(matches!(
        sampler.tick(&profile, &base),
        (Status::Unavailable, RETRY)
    ));
    warmup(&mut sampler);
    std::fs::remove_dir_all(base)?;
    Ok(())
}
