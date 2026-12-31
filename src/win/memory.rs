//! Ownership of movable Windows memory used by OLE and the clipboard.
use std::mem::ManuallyDrop;
use windows_sys::Win32::{
    Foundation::{GlobalFree, HGLOBAL},
    System::Memory::*,
};

pub(crate) struct Global(HGLOBAL);

// A uniquely owned allocation is always unlocked when it leaves new().
unsafe impl Send for Global {}

impl Global {
    pub(crate) fn new(size: usize, initialize: impl FnOnce(*mut u8)) -> Option<Self> {
        if size == 0 {
            return None;
        }
        unsafe {
            let handle = GlobalAlloc(GHND, size);
            if handle.is_null() {
                return None;
            }
            let block = Self(handle);
            with_lock(handle, initialize)?;
            Some(block)
        }
    }

    pub(crate) fn handle(&self) -> HGLOBAL {
        self.0
    }

    /// Transfers ownership to a Windows API or STGMEDIUM.
    pub(crate) fn into_raw(self) -> HGLOBAL {
        ManuallyDrop::new(self).0
    }
}

impl Drop for Global {
    fn drop(&mut self) {
        unsafe {
            GlobalFree(self.0);
        }
    }
}

struct Locked(HGLOBAL);

impl Drop for Locked {
    fn drop(&mut self) {
        unsafe {
            GlobalUnlock(self.0);
        }
    }
}

/// The caller keeps the allocation alive. The pointer is valid only during f.
pub(crate) unsafe fn with_lock<T>(handle: HGLOBAL, f: impl FnOnce(*mut u8) -> T) -> Option<T> {
    let data = GlobalLock(handle);
    if data.is_null() {
        return None;
    }
    let _locked = Locked(handle);
    Some(f(data.cast()))
}
