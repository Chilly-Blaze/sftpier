//! Drive libssh2 exec channels with a progress-based timeout. A stalled
//! channel must never put the session back into blocking mode during Drop.
use super::control::Stop;
use super::{Remote, Result, failure};
use ssh2::{BlockDirections, Channel, ExtendedData, Session};
use std::os::windows::io::AsRawSocket;
use std::{
    io::{self, Read, Write},
    time::{Duration, Instant},
};
use windows_sys::Win32::Networking::WinSock::{
    POLLRDNORM, POLLWRNORM, WSAGetLastError, WSAPOLLFD, WSAPoll,
};

pub(crate) const IDLE_LIMIT: Duration = Duration::from_secs(120);
const CLOSE_LIMIT: Duration = Duration::from_secs(1);
const POLL_MS: i32 = 50;

pub(crate) struct Exec<'a> {
    remote: &'a Remote,
    channel: Option<Channel>,
    stop: &'a Stop,
    idle_limit: Duration,
    last: Instant,
    blocking: bool,
    closed: bool,
    require_exit: bool,
    was_cancelled: bool,
    deadline: Option<Instant>,
}

impl<'a> Exec<'a> {
    pub(crate) fn open(remote: &'a Remote, stop: &'a Stop, command: &str) -> Result<Self> {
        #[cfg(test)]
        let limit = Self::fixture_idle_limit();
        #[cfg(not(test))]
        let limit = IDLE_LIMIT;
        Self::open_with_limit(remote, stop, command, limit, false)
    }

    pub(crate) fn open_cleanup(remote: &'a Remote, stop: &'a Stop, command: &str) -> Result<Self> {
        Self::open_with_limit(remote, stop, command, Duration::from_secs(3), true)
    }

    fn open_with_limit(
        remote: &'a Remote,
        stop: &'a Stop,
        command: &str,
        idle_limit: Duration,
        cleanup: bool,
    ) -> Result<Self> {
        let blocking = remote.session.is_blocking();
        remote.session.set_blocking(false);
        let mut this = Self {
            remote,
            channel: None,
            stop,
            idle_limit,
            last: Instant::now(),
            blocking,
            closed: false,
            require_exit: false,
            was_cancelled: cleanup && stop.cancelled(),
            deadline: cleanup.then(|| Instant::now() + idle_limit),
        };
        let session = &remote.session;
        // If the open handshake stops midway, a retry on a fresh session
        // cannot accidentally inherit the original libssh2 operation.
        let channel = this.retry(|| session.channel_session()).inspect_err(|e| {
            if e.kind() == io::ErrorKind::TimedOut || stop.cancelled() {
                remote.interrupt();
            }
        })?;
        this.channel = Some(channel);
        this.retry_channel(|ch| ch.handle_extended_data(ExtendedData::Ignore))?;
        this.retry_channel(|ch| ch.exec(command))?;
        Ok(this)
    }

    fn retry<T>(
        &self,
        mut call: impl FnMut() -> std::result::Result<T, ssh2::Error>,
    ) -> io::Result<T> {
        loop {
            self.check()?;
            match call().map_err(io::Error::from) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    wait(&self.remote.session)?;
                }
                result => return result,
            }
        }
    }

    fn retry_channel<T>(
        &mut self,
        mut call: impl FnMut(&mut Channel) -> std::result::Result<T, ssh2::Error>,
    ) -> io::Result<T> {
        let mut channel = self.channel.take().unwrap();
        self.last = Instant::now();
        let result = self.retry(|| call(&mut channel));
        self.channel = Some(channel);
        result
    }

    fn check(&self) -> io::Result<()> {
        if self.stop.forced() || (!self.was_cancelled && self.stop.cancelled()) {
            // Use Other so std's read_exact/write_all do not retry cancellation.
            return Err(io::Error::other("传输已取消。"));
        }
        if self.last.elapsed() >= self.idle_limit
            || self
                .deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "远端通道超时，链路或远端进程长时间无进展。",
            ));
        }
        Ok(())
    }

    pub(crate) fn send_eof(&mut self) -> Result<()> {
        self.retry_channel(Channel::send_eof)?;
        Ok(())
    }

    pub(crate) fn require_process_exit(&mut self) {
        self.require_exit = true;
    }

    pub(crate) fn set_idle_limit(&mut self, limit: Duration) {
        self.idle_limit = limit;
        self.last = Instant::now();
    }

    #[cfg(test)]
    fn fixture_idle_limit() -> Duration {
        std::env::var("SFTPIER_TEST_IDLE_MS")
            .ok()
            .and_then(|value| value.parse().ok())
            .map_or(IDLE_LIMIT, Duration::from_millis)
    }

    // A partial input can still be consumed after a channel-close request.
    // Give the process a short chance to exit on EOF before considering cleanup.
    pub(crate) fn abort_input(mut self) {
        self.was_cancelled = self.stop.cancelled();
        self.last = Instant::now();
        self.deadline = Some(Instant::now() + CLOSE_LIMIT);
        let result = self.send_eof().and_then(|()| {
            let mut tail = [0; 1024];
            loop {
                if self.read(&mut tail)? == 0 {
                    break;
                }
                if tail.iter().any(|b| *b != 0) {
                    return Err(failure("远端进程仍在输出。"));
                }
            }
            self.retry_channel(Channel::wait_close)?;
            Ok(())
        });
        if result.is_ok() {
            self.closed = true;
        } else {
            self.remote.interrupt();
        }
    }

    pub(crate) fn finish_input(mut self, program: &str) -> Result<()> {
        if let Err(error) = self.send_eof() {
            self.abort_input();
            return Err(error);
        }
        let mut output = [0; 512];
        if self.read(&mut output)? != 0 {
            return Err(failure(format!("远端 {program} 输出了意外内容。")));
        }
        self.close(program)
    }

    pub(crate) fn close(mut self, program: &str) -> Result<()> {
        self.retry_channel(Channel::wait_close)?;
        self.closed = true;
        let channel = self.channel.as_ref().unwrap();
        let status = channel.exit_status()?;
        if let Some(signal) = channel.exit_signal()?.exit_signal {
            return Err(failure(format!("远端 {program} 被信号 {signal} 终止。")));
        }
        if status != 0 {
            return Err(failure(format!("远端 {program} 退出码 {status}。")));
        }
        Ok(())
    }
}

impl Exec<'_> {
    pub(crate) fn read_with(
        &mut self,
        buf: &mut [u8],
        mut check: impl FnMut() -> io::Result<()>,
    ) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.last = Instant::now();
        loop {
            self.check()?;
            check()?;
            let channel = self.channel.as_mut().unwrap();
            match channel.read(buf) {
                Ok(0) if channel.eof() => return Ok(0),
                Ok(n) if n > 0 => {
                    self.last = Instant::now();
                    return Ok(n);
                }
                Err(e) if e.kind() != io::ErrorKind::WouldBlock => return Err(e),
                _ => wait(&self.remote.session)?,
            }
        }
    }
}

impl Read for Exec<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read_with(buf, || Ok(()))
    }
}

impl Write for Exec<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.last = Instant::now();
        loop {
            self.check()?;
            let channel = self.channel.as_mut().unwrap();
            if channel.eof() {
                let status = channel.exit_status().unwrap_or(0);
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    if status == 0 {
                        "远端进程提前关闭了输入。".into()
                    } else {
                        format!("远端进程提前关闭了输入，退出码 {status}。")
                    },
                ));
            }
            match channel.write(buf) {
                Ok(n) if n > 0 => {
                    self.last = Instant::now();
                    return Ok(n);
                }
                Err(e) if e.kind() != io::ErrorKind::WouldBlock => return Err(e),
                _ => wait(&self.remote.session)?,
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        // Channel::flush discards unread SSH output. Only flush the caller's BufWriter.
        Ok(())
    }
}

impl Drop for Exec<'_> {
    fn drop(&mut self) {
        if let Some(mut channel) = self.channel.take() {
            if self.stop.forced() {
                self.remote.interrupt();
            }
            if !self.closed && !self.remote.interrupted() {
                // A close acknowledgement alone does not confirm that a
                // remote process has finished consuming its buffered input.
                let mut confirmed = !self.require_exit || channel.eof();
                let start = Instant::now();
                loop {
                    match channel.close().map_err(io::Error::from) {
                        Ok(()) => break,
                        Err(e)
                            if e.kind() == io::ErrorKind::WouldBlock
                                && start.elapsed() < CLOSE_LIMIT
                                && wait(&self.remote.session).is_ok() => {}
                        Err(_) => {
                            confirmed = false;
                            break;
                        }
                    }
                }
                if !confirmed {
                    self.remote.interrupt();
                }
            }
            drop(channel);
        }
        self.remote.session.set_blocking(self.blocking);
    }
}

fn wait(session: &Session) -> io::Result<()> {
    let events = match session.block_directions() {
        BlockDirections::Inbound => POLLRDNORM,
        BlockDirections::Outbound => POLLWRNORM,
        BlockDirections::Both => POLLRDNORM | POLLWRNORM,
        BlockDirections::None => {
            std::thread::sleep(Duration::from_millis(10));
            return Ok(());
        }
    };
    let mut poll = WSAPOLLFD {
        fd: session.as_raw_socket() as usize,
        events,
        revents: 0,
    };
    let start = Instant::now();
    if unsafe { WSAPoll(&mut poll, 1, POLL_MS) } < 0 {
        return Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }));
    }
    // Some zero-window retries still report an immediately writable socket.
    if start.elapsed() < Duration::from_millis(1) {
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}
