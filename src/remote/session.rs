//! SFTP session lifetime. Reconnect only before starting a new operation.
use super::{HostPolicy, Notice, Remote, Result, authenticated_session, failure};
use crate::config::Profile;
use ssh2::ErrorCode;
use std::{io, net::TcpStream, path::Path, time::Duration};

pub(crate) const HEARTBEAT: Duration = Duration::from_secs(30);

/// Check the actual SFTP service without saving a profile or a first-use pin.
pub fn probe(profile: &Profile, base: &Path) -> Result<()> {
    let remote = Remote::open(profile, base, HostPolicy::Probe)?;
    remote
        .sftp
        .opendir(Path::new(&profile.path))
        .map_err(|e| failure(format!("无法打开远程路径：{e}")))?;
    Ok(())
}

impl Remote {
    pub(crate) fn connect(profile: &Profile, base: &Path) -> Result<Self> {
        Self::open(profile, base, HostPolicy::Remember)
    }

    fn open(profile: &Profile, base: &Path, policy: HostPolicy) -> Result<Self> {
        let session = authenticated_session(profile, base, 12_000, policy)?;
        session.set_keepalive(true, HEARTBEAT.as_secs() as u32);
        let sftp = session
            .sftp()
            .map_err(|e| failure(format!("无法启动 SFTP：{e}")))?;
        Ok(Self {
            sftp,
            session,
            platform: profile.platform,
            profile: profile.clone(),
            base: base.to_owned(),
            interrupted: std::cell::Cell::new(false),
            notify: None,
        })
    }

    // Require a round trip before starting work. A successful keepalive write alone
    // cannot detect a half-open TCP connection. Never replay a partial mutation.
    pub(crate) fn ensure_connected(&mut self) -> Result<()> {
        self.ensure_connected_if(|| Ok(()))
    }

    pub(crate) fn ensure_connected_if(&mut self, check: impl FnOnce() -> Result<()>) -> Result<()> {
        let reconnect = !self.reachable();
        check()?;
        if reconnect {
            self.reconnect()?;
        }
        Ok(())
    }

    pub(crate) fn maintain(&self) {
        if !self.interrupted() && (self.session.keepalive_send().is_err() || !self.reachable()) {
            self.interrupt();
        }
    }

    fn reachable(&self) -> bool {
        !self.interrupted()
            && match self.sftp.stat(Path::new(".")) {
                Ok(_) => true,
                Err(e) => matches!(e.code(), ErrorCode::SFTP(code) if code != 6 && code != 7),
            }
    }

    fn reconnect(&mut self) -> Result<()> {
        self.interrupt();
        let mut next = Self::open(&self.profile, &self.base, HostPolicy::RequireKnown)?;
        next.platform = self.platform;
        next.notify = self.notify.take();
        *self = next;
        self.announce(Notice::Connection(true));
        Ok(())
    }

    pub(crate) fn interrupted(&self) -> bool {
        self.interrupted.get()
    }

    pub(crate) fn interrupt(&self) {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock::{SD_BOTH, shutdown};
        if self.interrupted.replace(true) {
            return;
        }
        self.announce(Notice::Connection(false));
        unsafe { shutdown(self.session.as_raw_socket() as usize, SD_BOTH) };
    }

    pub(crate) fn transfer_socket(&self) -> io::Result<TcpStream> {
        use std::os::windows::io::{AsRawSocket, BorrowedSocket};
        let socket = unsafe { BorrowedSocket::borrow_raw(self.session.as_raw_socket()) };
        Ok(TcpStream::from(socket.try_clone_to_owned()?))
    }
}
