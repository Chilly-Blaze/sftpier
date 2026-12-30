//! Each shell owns its SSH transport. Long SFTP operations must not hold
//! the session lock needed for keystrokes, output or window-change requests.
use crate::{
    config::Profile,
    remote::{self, Result, failure},
};
use ssh2::{Channel, ExtendedData, Session};
use std::{
    io::{self, Read, Write},
    net::{Shutdown, TcpStream},
    num::NonZeroU16,
    path::Path,
    sync::{
        Arc, OnceLock,
        mpsc::{self, Receiver, Sender, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Size {
    pub cols: NonZeroU16,
    pub rows: NonZeroU16,
}

pub(super) enum Output {
    Ready,
    Bytes(Vec<u8>),
    Failed(String),
}

pub(super) enum Input {
    Bytes(Vec<u8>),
    Resize(Size),
}

pub(super) struct Shell {
    pub input: Sender<Input>,
    pub output: Receiver<Output>,
    // The first writer publishes a socket, or cancels a pending dial with None.
    socket: Arc<OnceLock<Option<TcpStream>>>,
}

impl Shell {
    pub fn start(profile: &Profile, base: &Path, size: Size) -> Self {
        let (input, commands) = mpsc::channel();
        // Bound output even when a modal Windows dialog stalls the UI.
        let (events, output) = mpsc::sync_channel(16);
        let socket = Arc::new(OnceLock::new());
        let connection = Arc::clone(&socket);
        let profile = profile.clone();
        let base = base.to_owned();
        thread::spawn(move || {
            let (session, mut channel) = match open(&profile, &base, size, &connection) {
                Ok(pair) => pair,
                Err(e) => {
                    let _ = events.send(Output::Failed(e.to_string()));
                    return;
                }
            };
            session.set_blocking(false);
            if events.send(Output::Ready).is_ok() {
                let _ = pump(&session, &mut channel, commands, &events);
            }
            if let Some(Some(socket)) = connection.get() {
                let _ = socket.shutdown(Shutdown::Both);
            }
        });
        Self {
            input,
            output,
            socket,
        }
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        if let Some(socket) = self.socket.get_or_init(|| None) {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

fn open(
    profile: &Profile,
    base: &Path,
    size: Size,
    connection: &OnceLock<Option<TcpStream>>,
) -> Result<(Session, Channel)> {
    let stream = remote::dial(profile)?;
    stream.set_nodelay(true)?;
    connection
        .set(Some(stream.try_clone()?))
        .map_err(|_| failure("连接已结束"))?;
    let session = remote::authenticate(
        stream,
        profile,
        base,
        8000,
        remote::HostPolicy::RequireKnown,
    )?;
    session.set_keepalive(true, 30);
    let mut channel = session.channel_session()?;
    channel.handle_extended_data(ExtendedData::Merge)?;
    channel
        .request_pty(
            "xterm-256color",
            None,
            Some((size.cols.get().into(), size.rows.get().into(), 0, 0)),
        )
        .map_err(|_| failure("服务器未能分配终端（PTY）。"))?;
    channel
        .shell()
        .map_err(|_| failure("服务器未能启动远程 Shell。"))?;
    Ok((session, channel))
}

fn pump(
    session: &Session,
    channel: &mut Channel,
    commands: Receiver<Input>,
    events: &SyncSender<Output>,
) -> io::Result<()> {
    let mut buffer = [0; 8192];
    let mut pending = None;
    let mut offset = 0;
    let mut heartbeat = Instant::now();
    loop {
        // libssh2 requires a would-block write to be retried with exactly
        // the same slice. Keep draining stdout while the remote PTY is full.
        let mut progress = false;
        if let Some(request) = &pending {
            let result = match request {
                Input::Bytes(bytes) => channel.write(&bytes[offset..]).map(|count| {
                    offset += count;
                    progress = count != 0;
                    offset == bytes.len()
                }),
                Input::Resize(size) => channel
                    .request_pty_size(size.cols.get().into(), size.rows.get().into(), None, None)
                    .map(|_| true)
                    .map_err(io::Error::from),
            };
            match result {
                Ok(true) => {
                    pending = None;
                    offset = 0;
                    progress = true;
                }
                Ok(false) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
        } else if heartbeat.elapsed() >= Duration::from_secs(30) {
            session.keepalive_send()?;
            heartbeat = Instant::now();
        }
        match channel.read(&mut buffer) {
            Ok(0) if channel.eof() => return Ok(()),
            Ok(0) => {}
            Ok(n) => {
                if events.send(Output::Bytes(buffer[..n].to_vec())).is_err() {
                    return Ok(());
                }
                progress = true;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
        let wait = if progress {
            Duration::ZERO
        } else {
            Duration::from_millis(16)
        };
        if pending.is_none() {
            match commands.recv_timeout(wait) {
                Ok(request) => pending = Some(request),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            }
        } else if !progress {
            thread::sleep(wait);
        }
    }
}
