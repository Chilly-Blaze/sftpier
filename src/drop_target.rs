#![allow(unsafe_op_in_unsafe_fn)]

use std::{ffi::{OsString, c_void}, os::windows::ffi::OsStringExt, path::PathBuf, ptr::null_mut};
use windows_sys::{
    Win32::{Foundation::*, System::{Com::*, Ole::*}, UI::{Shell::*, WindowsAndMessaging::SendMessageW}},
    core::{GUID, HRESULT},
};

pub const DRAG: u32 = 0x8000 + 41;
pub const DROP: u32 = 0x8000 + 42;
pub const LEAVE: u32 = 0x8000 + 43;

pub struct Files {
    pub point: POINT,
    pub paths: Vec<PathBuf>,
}

type Query = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;
type Ref = unsafe extern "system" fn(*mut c_void) -> u32;

#[repr(C)]
struct DataVtable {
    query: Query,
    add: Ref,
    release: Ref,
    get: unsafe extern "system" fn(*mut Data, *const FORMATETC, *mut STGMEDIUM) -> HRESULT,
    get_here: usize,
    query_get: unsafe extern "system" fn(*mut Data, *const FORMATETC) -> HRESULT,
}

#[repr(C)]
struct Data { vtable: *const DataVtable }

#[repr(C)]
struct Vtable {
    query: Query,
    add: Ref,
    release: Ref,
    enter: unsafe extern "system" fn(*mut Target, *mut Data, u32, POINT, *mut u32) -> HRESULT,
    over: unsafe extern "system" fn(*mut Target, u32, POINT, *mut u32) -> HRESULT,
    leave: unsafe extern "system" fn(*mut Target) -> HRESULT,
    drop: unsafe extern "system" fn(*mut Target, *mut Data, u32, POINT, *mut u32) -> HRESULT,
}

#[repr(C)]
struct Target {
    vtable: *const Vtable,
    references: std::cell::Cell<u32>,
    accepts: std::cell::Cell<bool>,
    window: HWND,
}

static VTABLE: Vtable = Vtable { query, add, release, enter, over, leave, drop };

pub struct Registration(HWND);

impl Registration {
    pub unsafe fn register(list: HWND, window: HWND) -> std::io::Result<Self> {
        let target = Box::into_raw(Box::new(Target {
            vtable: &VTABLE, references: 1.into(), accepts: false.into(), window,
        }));
        let hr = RegisterDragDrop(list, target.cast());
        release(target.cast());
        if hr < 0 { return Err(std::io::Error::from_raw_os_error(hr)); }
        Ok(Self(list))
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        unsafe { RevokeDragDrop(self.0); }
    }
}

unsafe extern "system" fn query(this: *mut c_void, id: *const GUID, out: *mut *mut c_void) -> HRESULT {
    *out = null_mut();
    let id = &*id;
    if id.data2 == 0 && id.data3 == 0 && id.data4 == [0xc0, 0, 0, 0, 0, 0, 0, 0x46]
        && matches!(id.data1, 0 | 0x122) {
        *out = this;
        add(this);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn add(this: *mut c_void) -> u32 {
    let refs = &(*this.cast::<Target>()).references;
    let count = refs.get() + 1;
    refs.set(count);
    count
}

unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    let target = this.cast::<Target>();
    let count = (*target).references.get() - 1;
    if count == 0 { std::mem::drop(Box::from_raw(target)); }
    else { (*target).references.set(count); }
    count
}

fn file_format() -> FORMATETC {
    FORMATETC { cfFormat: CF_HDROP, ptd: null_mut(), dwAspect: DVASPECT_CONTENT,
        lindex: -1, tymed: TYMED_HGLOBAL as u32 }
}

unsafe extern "system" fn enter(target: *mut Target, data: *mut Data, keys: u32, point: POINT, effect: *mut u32) -> HRESULT {
    (*target).accepts.set(!data.is_null() && ((*(*data).vtable).query_get)(data, &file_format()) == S_OK);
    over(target, keys, point, effect)
}

unsafe extern "system" fn over(target: *mut Target, _: u32, point: POINT, effect: *mut u32) -> HRESULT {
    let target = &*target;
    let accepted = target.accepts.get() && *effect & DROPEFFECT_COPY != 0
        && SendMessageW(target.window, DRAG, 0, &point as *const _ as isize) != 0;
    if !accepted { SendMessageW(target.window, LEAVE, 0, 0); }
    *effect = if accepted { DROPEFFECT_COPY } else { DROPEFFECT_NONE };
    S_OK
}

unsafe extern "system" fn leave(target: *mut Target) -> HRESULT {
    (*target).accepts.set(false);
    SendMessageW((*target).window, LEAVE, 0, 0);
    S_OK
}

unsafe extern "system" fn drop(target: *mut Target, data: *mut Data, _: u32, point: POINT, effect: *mut u32) -> HRESULT {
    let allowed = *effect & DROPEFFECT_COPY != 0 && (*target).accepts.get();
    *effect = DROPEFFECT_NONE;
    leave(target);
    if !allowed || data.is_null() { return S_OK; }
    let mut medium = STGMEDIUM::default();
    if ((*(*data).vtable).get)(data, &file_format(), &mut medium) < 0 { return S_OK; }
    let paths = if medium.tymed == TYMED_HGLOBAL as u32 {
        let handle = medium.u.hGlobal;
        (0..DragQueryFileW(handle, u32::MAX, null_mut(), 0)).filter_map(|i| {
            let n = DragQueryFileW(handle, i, null_mut(), 0);
            let mut path = vec![0; n as usize + 1];
            let actual = DragQueryFileW(handle, i, path.as_mut_ptr(), n + 1);
            (actual > 0).then(|| PathBuf::from(OsString::from_wide(&path[..actual as usize])))
        }).collect()
    } else { Vec::new() };
    ReleaseStgMedium(&mut medium);
    let mut files = Files { paths, point };
    if !files.paths.is_empty()
        && SendMessageW((*target).window, DROP, 0, &mut files as *mut Files as isize) != 0 {
        *effect = DROPEFFECT_COPY;
    }
    S_OK
}

pub unsafe fn select_folder(owner: HWND) -> Option<PathBuf> {
    let prompt = crate::win::wide("选择下载保存目录");
    let info = BROWSEINFOW { hwndOwner: owner, lpszTitle: prompt.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE, ..Default::default() };
    let pid = SHBrowseForFolderW(&info);
    if pid.is_null() { return None; }
    let mut path = vec![0; 32768];
    let result = SHGetPathFromIDListEx(pid, path.as_mut_ptr(), path.len() as u32, 0);
    CoTaskMemFree(pid.cast());
    let n = path.iter().position(|c| *c == 0).unwrap_or(path.len());
    (result != 0 && n > 0).then(|| PathBuf::from(OsString::from_wide(&path[..n])))
}

pub struct Ole;

impl Ole {
    pub unsafe fn init() -> std::io::Result<Self> {
        let hr = OleInitialize(std::ptr::null());
        if hr < 0 { Err(std::io::Error::from_raw_os_error(hr)) } else { Ok(Self) }
    }
}

impl Drop for Ole {
    fn drop(&mut self) { unsafe { OleUninitialize(); } }
}
