#![allow(unsafe_op_in_unsafe_fn)]

use std::{
    ffi::{OsString, c_void},
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    ptr::null_mut,
};
use windows_sys::{
    Win32::{
        Foundation::*,
        System::{Com::*, Ole::*},
        UI::{Shell::*, WindowsAndMessaging::SendMessageW},
    },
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
struct Data {
    vtable: *const DataVtable,
}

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

static VTABLE: Vtable = Vtable {
    query,
    add,
    release,
    enter,
    over,
    leave,
    drop,
};

pub struct Registration(HWND);

impl Registration {
    pub unsafe fn register(list: HWND, window: HWND) -> std::io::Result<Self> {
        let target = Box::into_raw(Box::new(Target {
            vtable: &VTABLE,
            references: 1.into(),
            accepts: false.into(),
            window,
        }));
        let hr = RegisterDragDrop(list, target.cast());
        release(target.cast());
        if hr < 0 {
            return Err(std::io::Error::from_raw_os_error(hr));
        }
        Ok(Self(list))
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        unsafe {
            RevokeDragDrop(self.0);
        }
    }
}

unsafe extern "system" fn query(
    this: *mut c_void,
    id: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    *out = null_mut();
    let id = &*id;
    if id.data2 == 0
        && id.data3 == 0
        && id.data4 == [0xc0, 0, 0, 0, 0, 0, 0, 0x46]
        && matches!(id.data1, 0 | 0x122)
    {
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
    if count == 0 {
        std::mem::drop(Box::from_raw(target));
    } else {
        (*target).references.set(count);
    }
    count
}

fn file_format() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP,
        ptd: null_mut(),
        dwAspect: DVASPECT_CONTENT,
        lindex: -1,
        tymed: TYMED_HGLOBAL as u32,
    }
}

unsafe extern "system" fn enter(
    target: *mut Target,
    data: *mut Data,
    keys: u32,
    point: POINT,
    effect: *mut u32,
) -> HRESULT {
    (*target)
        .accepts
        .set(!data.is_null() && ((*(*data).vtable).query_get)(data, &file_format()) == S_OK);
    over(target, keys, point, effect)
}

unsafe extern "system" fn over(
    target: *mut Target,
    _: u32,
    point: POINT,
    effect: *mut u32,
) -> HRESULT {
    let target = &*target;
    let accepted = target.accepts.get()
        && *effect & DROPEFFECT_COPY != 0
        && SendMessageW(target.window, DRAG, 0, &point as *const _ as isize) != 0;
    if !accepted {
        SendMessageW(target.window, LEAVE, 0, 0);
    }
    *effect = if accepted {
        DROPEFFECT_COPY
    } else {
        DROPEFFECT_NONE
    };
    S_OK
}

unsafe extern "system" fn leave(target: *mut Target) -> HRESULT {
    (*target).accepts.set(false);
    SendMessageW((*target).window, LEAVE, 0, 0);
    S_OK
}

unsafe extern "system" fn drop(
    target: *mut Target,
    data: *mut Data,
    _: u32,
    point: POINT,
    effect: *mut u32,
) -> HRESULT {
    let allowed = *effect & DROPEFFECT_COPY != 0 && (*target).accepts.get();
    *effect = DROPEFFECT_NONE;
    leave(target);
    if !allowed || data.is_null() {
        return S_OK;
    }
    let mut medium = STGMEDIUM::default();
    if ((*(*data).vtable).get)(data, &file_format(), &mut medium) < 0 {
        return S_OK;
    }
    let paths = if medium.tymed == TYMED_HGLOBAL as u32 {
        let handle = medium.u.hGlobal;
        (0..DragQueryFileW(handle, u32::MAX, null_mut(), 0))
            .filter_map(|i| {
                let n = DragQueryFileW(handle, i, null_mut(), 0);
                let mut path = vec![0; n as usize + 1];
                let actual = DragQueryFileW(handle, i, path.as_mut_ptr(), n + 1);
                (actual > 0).then(|| PathBuf::from(OsString::from_wide(&path[..actual as usize])))
            })
            .collect()
    } else {
        Vec::new()
    };
    ReleaseStgMedium(&mut medium);
    let mut files = Files { paths, point };
    if !files.paths.is_empty()
        && SendMessageW((*target).window, DROP, 0, &mut files as *mut Files as isize) != 0
    {
        *effect = DROPEFFECT_COPY;
    }
    S_OK
}

pub unsafe fn select_folder(owner: HWND) -> Option<PathBuf> {
    let prompt = crate::win::wide("选择下载保存目录");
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

pub struct Ole;

impl Ole {
    pub unsafe fn init() -> std::io::Result<Self> {
        let hr = OleInitialize(std::ptr::null());
        if hr < 0 {
            Err(std::io::Error::from_raw_os_error(hr))
        } else {
            Ok(Self)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, ptr::null};
    use windows_sys::Win32::{System::Memory::*, UI::WindowsAndMessaging::*};

    thread_local! {
        static RECEIVED: RefCell<Option<Files>> = const { RefCell::new(None) };
    }

    unsafe extern "system" fn window(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            DRAG => 1,
            DROP => {
                let incoming = &mut *(lp as *mut Files);
                RECEIVED.with(|slot| {
                    slot.replace(Some(Files {
                        point: incoming.point,
                        paths: std::mem::take(&mut incoming.paths),
                    }))
                });
                1
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }

    unsafe extern "system" fn query_files(_: *mut Data, format: *const FORMATETC) -> HRESULT {
        let format = &*format;
        if format.cfFormat == CF_HDROP && format.tymed == TYMED_HGLOBAL as u32 {
            S_OK
        } else {
            E_NOTIMPL
        }
    }

    unsafe extern "system" fn data_query(
        _: *mut c_void,
        _: *const GUID,
        _: *mut *mut c_void,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "system" fn data_ref(_: *mut c_void) -> u32 {
        1
    }

    unsafe extern "system" fn data_get(
        _: *mut Data,
        format: *const FORMATETC,
        result: *mut STGMEDIUM,
    ) -> HRESULT {
        if query_files(null_mut(), format) != S_OK {
            return E_NOTIMPL;
        }
        let names: Vec<u16> = "C:\\example\\项目.txt\0C:\\example\\目录\0\0"
            .encode_utf16()
            .collect();
        let offset = size_of::<DROPFILES>();
        let handle = GlobalAlloc(GHND, offset + names.len() * 2);
        if handle.is_null() {
            return E_OUTOFMEMORY;
        }
        let ptr = GlobalLock(handle);
        if ptr.is_null() {
            GlobalFree(handle);
            return E_OUTOFMEMORY;
        }
        let header = &mut *ptr.cast::<DROPFILES>();
        header.pFiles = offset as u32;
        header.fWide = 1;
        std::ptr::copy_nonoverlapping(
            names.as_ptr(),
            ptr.cast::<u8>().add(offset).cast(),
            names.len(),
        );
        GlobalUnlock(handle);
        (*result).tymed = TYMED_HGLOBAL as u32;
        (*result).u.hGlobal = handle;
        S_OK
    }

    #[test]
    fn native_drop_reads_multiple_unicode_paths() {
        unsafe {
            let _ole = Ole::init().unwrap();
            let class = "SftPier.Test.Drop";
            crate::win::register(class, Some(window)).unwrap();
            let name = crate::win::wide(class);
            let hwnd = CreateWindowExW(
                0,
                name.as_ptr(),
                null(),
                WS_OVERLAPPED,
                0,
                0,
                200,
                100,
                null_mut(),
                null_mut(),
                crate::win::instance(),
                null(),
            );
            assert!(!hwnd.is_null());
            let registered = Registration::register(hwnd, hwnd).unwrap();
            let mut target = Target {
                vtable: &VTABLE,
                references: 1.into(),
                accepts: false.into(),
                window: hwnd,
            };
            let data_vtable = DataVtable {
                query: data_query,
                add: data_ref,
                release: data_ref,
                get: data_get,
                get_here: 0,
                query_get: query_files,
            };
            let mut object = Data {
                vtable: &data_vtable,
            };
            let point = POINT { x: 34, y: 56 };
            let mut effect = DROPEFFECT_COPY | DROPEFFECT_MOVE;
            assert_eq!(
                (VTABLE.enter)(&mut target, &mut object, 0, point, &mut effect),
                S_OK
            );
            assert_eq!(effect, DROPEFFECT_COPY);
            assert_eq!(
                (VTABLE.drop)(&mut target, &mut object, 0, point, &mut effect),
                S_OK
            );
            assert_eq!(effect, DROPEFFECT_COPY);
            let received = RECEIVED.with(|slot| slot.take()).unwrap();
            assert_eq!((received.point.x, received.point.y), (34, 56));
            assert_eq!(
                received.paths,
                [
                    PathBuf::from(r"C:\example\项目.txt"),
                    PathBuf::from(r"C:\example\目录")
                ]
            );
            std::mem::drop(registered);
            DestroyWindow(hwnd);
            UnregisterClassW(name.as_ptr(), crate::win::instance());
        }
    }
}
