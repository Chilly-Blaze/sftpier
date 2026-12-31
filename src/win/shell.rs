//! Shell interactions run on the thread that initialized OLE.
use super::wide;
use std::{ffi::OsString, marker::PhantomData, os::windows::ffi::OsStringExt, path::PathBuf};
use windows_sys::Win32::{
    Foundation::HWND,
    System::{
        Com::CoTaskMemFree,
        Ole::{OleInitialize, OleUninitialize},
    },
    UI::{Controls::Dialogs::*, Shell::*},
};

pub unsafe fn select_folder(owner: HWND) -> Option<PathBuf> {
    let prompt = wide("选择下载保存目录");
    let info = BROWSEINFOW {
        hwndOwner: owner,
        lpszTitle: prompt.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
        ..Default::default()
    };
    let pid = SHBrowseForFolderW(&info);
    if pid.is_null() {
        return None;
    }
    let mut path = vec![0; 32768];
    let result = SHGetPathFromIDListEx(pid, path.as_mut_ptr(), path.len() as u32, 0);
    CoTaskMemFree(pid.cast());
    let n = path.iter().position(|c| *c == 0).unwrap_or(path.len());
    (result != 0 && n > 0).then(|| PathBuf::from(OsString::from_wide(&path[..n])))
}

/// OLE initialization and teardown must run on the same thread.
pub struct Ole(PhantomData<*mut ()>);

impl Ole {
    pub unsafe fn init() -> std::io::Result<Self> {
        let hr = OleInitialize(std::ptr::null());
        if hr < 0 {
            Err(std::io::Error::from_raw_os_error(hr))
        } else {
            Ok(Self(PhantomData))
        }
    }
}

impl Drop for Ole {
    fn drop(&mut self) {
        unsafe {
            OleUninitialize();
        }
    }
}

pub unsafe fn choose_file(hwnd: HWND, title: &str) -> Option<PathBuf> {
    let mut path = vec![0; 32768];
    let title = wide(title);
    let mut picker = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFile: path.as_mut_ptr(),
        nMaxFile: path.len() as u32,
        lpstrTitle: title.as_ptr(),
        Flags: OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR | OFN_EXPLORER,
        ..Default::default()
    };
    if GetOpenFileNameW(&mut picker) == 0 {
        return None;
    }
    let end = path.iter().position(|c| *c == 0).unwrap_or(path.len());
    Some(PathBuf::from(OsString::from_wide(&path[..end])))
}
