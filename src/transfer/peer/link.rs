//! Cancellable, bounded I/O and length-prefixed JSON frames for a local pipe.
use crate::{
    remote::exec,
    remote::{Result, failure},
    transfer::Stop,
};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::File,
    io::{self, Read, Write},
    time::{Duration, Instant},
};
use std::{os::windows::io::AsRawHandle, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::ERROR_NO_DATA,
    System::Pipes::{PIPE_NOWAIT, PeekNamedPipe, SetNamedPipeHandleState},
};

// A control frame is followed by raw file bytes only after both workers agree
// to relay. Polling reads also notice cancellation while the other host works.
pub(super) struct Link<'a> {
    pipe: File,
    pub(super) stop: &'a Stop,
}

impl<'a> Link<'a> {
    pub(super) fn new(pipe: File, stop: &'a Stop) -> Result<Self> {
        if unsafe {
            SetNamedPipeHandleState(pipe.as_raw_handle(), &PIPE_NOWAIT, null_mut(), null_mut())
        } == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        Ok(Self { pipe, stop })
    }

    pub(super) fn available(&self) -> io::Result<u32> {
        let mut n = 0;
        if unsafe {
            PeekNamedPipe(
                self.pipe.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut n,
                null_mut(),
            )
        } == 0
        {
            return Err(crate::transfer::failure::peer_closed());
        }
        Ok(n)
    }

    pub(super) fn frame(&mut self, message: &impl Serialize) -> Result<()> {
        let bytes = serde_json::to_vec(message)?;
        self.write_all(&u32::try_from(bytes.len())?.to_le_bytes())?;
        self.write_all(&bytes)?;
        Ok(())
    }

    pub(super) fn read<T: DeserializeOwned>(&mut self) -> Result<T> {
        let mut len = [0; 4];
        self.read_exact(&mut len)?;
        read_frame(self, len, 128 * 1024 * 1024)
    }
}

pub(super) fn read_frame<T: DeserializeOwned>(
    input: &mut impl Read,
    len: [u8; 4],
    max: usize,
) -> Result<T> {
    let len = u32::from_le_bytes(len) as usize;
    if len > max {
        return Err(failure("跨窗口消息过大。"));
    }
    let mut bytes = vec![0; len];
    input.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

impl Write for Link<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        let start = Instant::now();
        loop {
            self.check_wait(start)?;
            // The reverse pipe has a 4 KiB quota. A write larger than the
            // currently available quota may keep returning zero in NOWAIT.
            match self.pipe.write(&bytes[..bytes.len().min(4096)]) {
                Ok(0) => {
                    self.available()?;
                }
                Ok(n) => return Ok(n),
                Err(e) if e.raw_os_error() == Some(ERROR_NO_DATA as i32) => {
                    self.available()?;
                }
                Err(_) => return Err(crate::transfer::failure::peer_closed()),
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Read for Link<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let start = Instant::now();
        loop {
            self.check_wait(start)?;
            let available = self.available()? as usize;
            if available > 0 {
                let len = available.min(buf.len());
                return self
                    .pipe
                    .read(&mut buf[..len])
                    .map_err(|_| crate::transfer::failure::peer_closed());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Link<'_> {
    fn check_wait(&self, start: Instant) -> io::Result<()> {
        self.stop.check()?;
        if start.elapsed() >= exec::IDLE_LIMIT + Duration::from_secs(5) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "跨窗口传输长时间无进展。",
            ));
        }
        Ok(())
    }
}
