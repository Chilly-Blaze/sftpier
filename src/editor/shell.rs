//! Windows file associations and application lifecycle. No SFTP state lives here.
use crate::{
    remote::{Result, failure},
    win::wide,
};
use std::{io, os::windows::ffi::OsStrExt, path::Path};
use windows_sys::Win32::{
    Foundation::*,
    System::Threading::WaitForSingleObject,
    UI::{Shell::*, WindowsAndMessaging::*},
};

pub(crate) fn supported(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "txt"
                    | "log"
                    | "md"
                    | "csv"
                    | "tsv"
                    | "json"
                    | "toml"
                    | "yaml"
                    | "yml"
                    | "xml"
                    | "ini"
                    | "conf"
                    | "cfg"
                    | "jpg"
                    | "jpeg"
                    | "png"
                    | "gif"
                    | "bmp"
                    | "webp"
                    | "tif"
                    | "tiff"
                    | "pdf"
            )
        })
}

pub(super) fn launch(path: &Path, name: &str) -> Result<EditorProcess> {
    if supported(name) {
        open_default(path)
    } else {
        choose_application(path)
    }
}

pub(super) struct EditorProcess(pub(super) isize);

impl EditorProcess {
    pub(super) fn running(&self) -> Option<bool> {
        if self.0 == 0 {
            return None;
        }
        match unsafe { WaitForSingleObject(self.0 as HANDLE, 0) } {
            WAIT_OBJECT_0 => Some(false),
            WAIT_TIMEOUT => Some(true),
            _ => None,
        }
    }
}

impl Drop for EditorProcess {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                CloseHandle(self.0 as HANDLE);
            }
        }
    }
}

fn choose_application(path: &Path) -> Result<EditorProcess> {
    let file: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let info = OPENASINFO {
        pcszFile: file.as_ptr(),
        oaifInFlags: OAIF_EXEC | OAIF_HIDE_REGISTRATION,
        ..Default::default()
    };
    let _ole = unsafe { crate::drop_target::Ole::init()? };
    let hr = unsafe { SHOpenWithDialog(std::ptr::null_mut(), &info) };
    match hr {
        S_OK => Ok(EditorProcess(0)),
        code if code == S_FALSE || code == 0x800704C7_u32 as i32 => {
            Err(io::Error::from(io::ErrorKind::Interrupted).into())
        }
        _ => Err(failure(format!("Windows 打开方式失败（0x{hr:08X}）。"))),
    }
}

fn open_default(path: &Path) -> Result<EditorProcess> {
    let file: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let directory: Vec<_> = path
        .parent()
        .unwrap()
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let verb = wide("open");
    unsafe {
        let _ole = crate::drop_target::Ole::init()?;
        let mut launch = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            lpVerb: verb.as_ptr(),
            lpFile: file.as_ptr(),
            lpDirectory: directory.as_ptr(),
            nShow: SW_SHOWNORMAL,
            ..Default::default()
        };
        if ShellExecuteExW(&mut launch) == 0 {
            return Err(failure(format!(
                "无法用 Windows 文件关联打开：{}",
                io::Error::last_os_error()
            )));
        }
        Ok(EditorProcess(launch.hProcess as isize))
    }
}

pub(super) fn editor_window(name: &str) -> bool {
    #[allow(unsafe_op_in_unsafe_fn)]
    unsafe extern "system" fn find(hwnd: HWND, param: LPARAM) -> windows_sys::core::BOOL {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let data = &mut *(param as *mut (&str, bool));
        let n = GetWindowTextLengthW(hwnd);
        if n <= 0 {
            return 1;
        }
        let mut title = vec![0; n as usize + 1];
        let n = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32);
        if String::from_utf16_lossy(&title[..n as usize]).contains(data.0) {
            data.1 = true;
            return 0;
        }
        1
    }
    let mut match_window = (name, false);
    unsafe {
        EnumWindows(
            Some(find),
            (&mut match_window as *mut (&str, bool)) as isize,
        );
    }
    match_window.1
}
