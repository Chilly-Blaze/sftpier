//! Cancellation is shared with the UI. Only a bound transfer may abort its socket.
use crate::remote::{Remote, Result};
use std::{
    io,
    net::{Shutdown, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Clone, Default)]
pub struct Stop(Arc<TransferControl>);

#[derive(Default)]
struct TransferControl {
    cancelled: AtomicBool,
    forced: AtomicBool,
    socket: Mutex<Option<TcpStream>>,
}

impl Stop {
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Relaxed)
    }

    pub(crate) fn check(&self) -> io::Result<()> {
        if self.cancelled() {
            return Err(io::Error::other("传输已取消。"));
        }
        Ok(())
    }

    pub fn force(&self) {
        self.cancel();
        self.0.forced.store(true, Ordering::Relaxed);
        if let Some(socket) = self.0.socket.lock().unwrap().as_ref() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    pub(crate) fn forced(&self) -> bool {
        self.0.forced.load(Ordering::Relaxed)
    }

    fn bind(&self, remote: &Remote) -> Result<()> {
        let mut socket = self.0.socket.lock().unwrap();
        self.check()?;
        *socket = Some(remote.transfer_socket()?);
        Ok(())
    }

    pub(crate) fn attach(&self, remote: &Remote) -> Result<Binding<'_>> {
        self.bind(remote)?;
        Ok(Binding(self))
    }

    pub(crate) fn reconnect(&self, remote: &mut Remote) -> Result<()> {
        remote.ensure_connected_if(|| Ok(self.check()?))?;
        self.bind(remote)
    }

    fn unbind(&self) {
        self.0.socket.lock().unwrap().take();
    }
}

pub(crate) struct Binding<'a>(&'a Stop);

impl Drop for Binding<'_> {
    fn drop(&mut self) {
        self.0.unbind();
    }
}
