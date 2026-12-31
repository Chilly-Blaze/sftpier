//! Resolve the per-user folder and import installations that stored data beside the EXE.
use super::{data_lock, hosts, store::Store};
use std::{
    ffi::OsString,
    fs::File,
    io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::Win32::{
    System::Com::CoTaskMemFree,
    UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath},
};

pub(super) const DATA_DIR: &str = "SftPier-data";

pub(super) fn user_data_dir() -> io::Result<PathBuf> {
    let mut path = null_mut();
    unsafe {
        let hr = SHGetKnownFolderPath(&FOLDERID_LocalAppData, 0, null_mut(), &mut path);
        if hr < 0 || path.is_null() {
            CoTaskMemFree(path.cast());
            return Err(io::Error::other(format!(
                "无法定位当前用户的 LocalAppData（{hr:#x}）。"
            )));
        }
        let mut len = 0;
        while *path.add(len) != 0 {
            len += 1;
        }
        let folder = OsString::from_wide(std::slice::from_raw_parts(path, len));
        CoTaskMemFree(path.cast());
        Ok(PathBuf::from(folder).join(DATA_DIR))
    }
}

pub(super) fn import(base: &Path, legacy: &Path) -> io::Result<Store> {
    let _lock = data_lock(base)?;
    // Another window may have completed migration while we waited.
    if let Some(current) = Store::read(base)? {
        return Ok(current);
    }
    if legacy.canonicalize()? == base.canonicalize()? {
        return Ok(Store::default());
    }
    // Older builds may still be writing. Never create a lock beside the EXE.
    let _legacy_lock = match File::open(legacy.join("instance.lock")) {
        Ok(file) => {
            file.lock_shared()?;
            Some(file)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let store = Store::read(legacy)?.unwrap_or_default();
    hosts::import(base, legacy)?;
    // Publish profiles last so failed imports can retry without duplicating pins.
    if !store.is_empty() {
        store.write(base)?;
    }
    Ok(store)
}
