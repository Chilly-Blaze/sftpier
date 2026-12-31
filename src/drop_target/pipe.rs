//! A single-use pipe is local to the two instances of the same executable.
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io,
    os::windows::{
        ffi::OsStringExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::INVALID_HANDLE_VALUE,
    Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom},
    Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
        SECURITY_SQOS_PRESENT,
    },
    System::{Pipes::*, Threading::*},
};

pub(super) struct Offer {
    pub(super) id: u128,
    pipe: File,
}

fn pipe_name(id: u128) -> String {
    format!(r"\\.\pipe\SftPier-{id:032x}")
}

unsafe fn check_process(pipe: &File, server: bool) -> io::Result<()> {
    let mut pid = 0;
    let query = if server {
        GetNamedPipeServerProcessId
    } else {
        GetNamedPipeClientProcessId
    };
    if query(pipe.as_raw_handle(), &mut pid) == 0 {
        return Err(io::Error::last_os_error());
    }
    let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    let process = OwnedHandle::from_raw_handle(process);
    let mut path = vec![0; 32768];
    let mut len = path.len() as u32;
    if QueryFullProcessImageNameW(
        process.as_raw_handle(),
        PROCESS_NAME_WIN32,
        path.as_mut_ptr(),
        &mut len,
    ) == 0
    {
        return Err(io::Error::last_os_error());
    }
    if pid == std::process::id()
        || OsString::from_wide(&path[..len as usize]) != std::env::current_exe()?
    {
        return Err(io::Error::other("请使用同一轻栈程序打开另一个窗口。"));
    }
    Ok(())
}

impl Offer {
    pub(super) unsafe fn create() -> io::Result<Self> {
        let mut bytes = [0; 16];
        if BCryptGenRandom(
            null_mut(),
            bytes.as_mut_ptr(),
            16,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        ) < 0
        {
            return Err(io::Error::other("无法创建拖放标识。"));
        }
        let id = u128::from_le_bytes(bytes);
        let handle = CreateNamedPipeW(
            crate::win::wide(&pipe_name(id)).as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_REJECT_REMOTE_CLIENTS,
            1,
            256 * 1024,
            4096,
            0,
            std::ptr::null(),
        );
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            id,
            pipe: File::from_raw_handle(handle),
        })
    }

    pub(super) unsafe fn connected(self) -> io::Result<File> {
        check_process(&self.pipe, false)?;
        Ok(self.pipe)
    }

    pub(super) unsafe fn accept(id: u128) -> io::Result<File> {
        let pipe = OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
            .open(pipe_name(id))?;
        check_process(&pipe, true)?;
        Ok(pipe)
    }
}

#[cfg(test)]
pub fn test_pipe() -> (File, File) {
    let offer = unsafe { Offer::create().unwrap() };
    let client = OpenOptions::new()
        .read(true)
        .write(true)
        .open(pipe_name(offer.id))
        .unwrap();
    (offer.pipe, client)
}

#[test]
fn an_offer_cannot_be_accepted_by_the_same_instance() {
    let offer = unsafe { Offer::create().unwrap() };
    let error = unsafe { Offer::accept(offer.id) }.unwrap_err();
    assert!(error.to_string().contains("另一个窗口"));
}

#[test]
fn two_processes_verify_the_same_offer() -> io::Result<()> {
    use std::{
        env,
        io::{Read, Write},
        process::Command,
        time::{Duration, Instant},
    };

    const CHILD: &str = "SFTPIER_PIPE_TEST_CHILD";
    if let Ok(id) = env::var(CHILD) {
        let mut client = unsafe { Offer::accept(id.parse().unwrap())? };
        client.write_all(b"ready")?;
        let mut ack = [0; 2];
        client.read_exact(&mut ack)?;
        assert_eq!(&ack, b"ok");
        return Ok(());
    }

    let offer = unsafe { Offer::create()? };
    let mut child = Command::new(env::current_exe()?)
        .args([
            "--exact",
            "drop_target::pipe::two_processes_verify_the_same_offer",
        ])
        .env(CHILD, offer.id.to_string())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let mut available = 0;
        unsafe {
            PeekNamedPipe(
                offer.pipe.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            );
        }
        if available > 0 {
            break;
        }
        if child.try_wait()?.is_some() || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("peer did not connect"));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut pipe = unsafe { offer.connected()? };
    let mut ready = [0; 5];
    pipe.read_exact(&mut ready)?;
    assert_eq!(&ready, b"ready");
    pipe.write_all(b"ok")?;
    assert!(child.wait()?.success());
    Ok(())
}
