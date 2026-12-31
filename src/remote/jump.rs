//! libssh2 takes a socket, not a Channel. Adapt each direct-tcpip channel to
//! a connected socket pair, retaining the parent session for the child's lifetime.
use super::{Result, failure};
use crate::config::Endpoint;
use ssh2::{BlockDirections, Channel, Session};
use std::{
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    os::windows::io::AsRawSocket,
    thread,
};
use windows_sys::Win32::Networking::WinSock::{
    POLLERR, POLLHUP, POLLNVAL, POLLRDNORM, POLLWRNORM, WSAPOLLFD, WSAPoll,
};

pub(super) fn forward(session: Session, next: &Endpoint) -> Result<TcpStream> {
    let host = next.host.trim_matches(['[', ']']);
    // The jump host resolves the next host, including private DNS names.
    let channel = session.channel_direct_tcpip(host, next.port, None)?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let client = TcpStream::connect(listener.local_addr()?)?;
    let (bridge, peer) = listener.accept()?;
    drop(listener);
    if peer != client.local_addr()? {
        return Err(failure("本地转发套接字不匹配。"));
    }
    client.set_nodelay(true)?;
    bridge.set_nodelay(true)?;
    bridge.set_nonblocking(true)?;
    session.set_blocking(false);
    thread::Builder::new().spawn(move || {
        // Closing either transport also wakes the adjacent relay.
        let _ = relay(session, channel, bridge);
    })?;
    Ok(client)
}

// A would-block libssh2 write must be retried with the same slice. Keep
// bounded, independent buffers so a full window never blocks reverse traffic.
#[derive(Default)]
struct Buffer {
    bytes: Vec<u8>,
    offset: usize,
    end: usize,
}

impl Buffer {
    fn pending(&self) -> bool {
        self.offset < self.end
    }

    fn pump(&mut self, from: &mut impl Read, to: &mut impl Write) -> io::Result<bool> {
        if !self.pending() {
            self.bytes.resize(32768, 0);
            self.end = from.read(&mut self.bytes)?;
            self.offset = 0;
            if self.end == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        let n = to.write(&self.bytes[self.offset..self.end])?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        self.offset += n;
        Ok(true)
    }

    fn step(&mut self, from: &mut impl Read, to: &mut impl Write) -> io::Result<bool> {
        match self.pump(from, to) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(false),
            result => result,
        }
    }
}

fn relay(session: Session, mut channel: Channel, mut local: TcpStream) -> io::Result<()> {
    let mut up = Buffer::default();
    let mut down = Buffer::default();
    loop {
        let sent = up.step(&mut local, &mut channel)?;
        let writable = up.pending()
            && matches!(
                session.block_directions(),
                BlockDirections::Outbound | BlockDirections::Both
            );
        let received = down.step(&mut channel, &mut local)?;
        if sent || received {
            continue;
        }
        let mut sockets = [
            WSAPOLLFD {
                fd: local.as_raw_socket() as usize,
                events: if up.pending() { 0 } else { POLLRDNORM }
                    | if down.pending() { POLLWRNORM } else { 0 },
                revents: 0,
            },
            WSAPOLLFD {
                fd: session.as_raw_socket() as usize,
                events: if down.pending() { 0 } else { POLLRDNORM }
                    | if writable { POLLWRNORM } else { 0 },
                revents: 0,
            },
        ];
        let ready = unsafe { WSAPoll(sockets.as_mut_ptr(), 2, 1000) };
        if ready < 0
            || sockets
                .iter()
                .any(|s| s.revents & (POLLERR | POLLHUP | POLLNVAL) != 0)
        {
            return Ok(());
        }
    }
}
