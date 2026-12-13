#![allow(unsafe_op_in_unsafe_fn)]

use std::{
    cell::{Cell, RefCell},
    ffi::{OsString, c_void},
    fs::{File, OpenOptions},
    io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    path::PathBuf,
    ptr::null_mut,
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom},
        Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
            SECURITY_SQOS_PRESENT,
        },
        System::{
            Com::*, DataExchange::RegisterClipboardFormatW, Memory::*, Ole::*, Pipes::*,
            Threading::*,
        },
        UI::{
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON},
            Shell::*,
            WindowsAndMessaging::SendMessageW,
        },
    },
    core::{BOOL, GUID, HRESULT},
};

pub const DRAG: u32 = 0x8000 + 41;
pub const DROP: u32 = 0x8000 + 42;
pub const LEAVE: u32 = 0x8000 + 43;

pub struct Files {
    pub point: POINT,
    pub paths: Vec<PathBuf>,
    pub peer: Option<File>,
}

// Only a random, single-drag pipe identifier travels through OLE. Both ends
// verify the process behind the pipe before exchanging any transfer data.
struct Offer {
    id: u128,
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
    unsafe fn create() -> io::Result<Self> {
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

    unsafe fn accept(handle: HGLOBAL) -> io::Result<File> {
        if GlobalSize(handle) < 16 {
            return Err(io::Error::other("无效的拖放标识。"));
        }
        let data = GlobalLock(handle);
        if data.is_null() {
            return Err(io::Error::last_os_error());
        }
        let id = data.cast::<u128>().read_unaligned();
        GlobalUnlock(handle);
        let pipe = OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
            .open(pipe_name(id))?;
        check_process(&pipe, true)?;
        Ok(pipe)
    }
}

pub enum Outcome {
    Cancelled,
    Explorer,
    Peer(File),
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

type Query = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;
type Ref = unsafe extern "system" fn(*mut c_void) -> u32;

#[repr(C)]
struct DataVtable {
    query: Query,
    add: Ref,
    release: Ref,
    get: unsafe extern "system" fn(*mut Data, *const FORMATETC, *mut STGMEDIUM) -> HRESULT,
    get_here: unsafe extern "system" fn(*mut Data, *const FORMATETC, *mut STGMEDIUM) -> HRESULT,
    query_get: unsafe extern "system" fn(*mut Data, *const FORMATETC) -> HRESULT,
}

#[repr(C)]
struct Data {
    vtable: *const DataVtable,
}

// Explorer copies real files and directories from CF_HDROP. Materialize them
// when the target asks for the format, and keep them alive with the data object.
#[repr(C)]
struct Outgoing {
    vtable: *const OutgoingVtable,
    peer_id: u128,
    requested_peer: Cell<bool>,
    references: Cell<u32>,
    staged: RefCell<Option<Option<Staged>>>,
    prepare: Box<dyn Fn() -> Option<Staged>>,
}

#[repr(C)]
struct OutgoingVtable {
    base: DataVtable,
    canonical: unsafe extern "system" fn(*mut Data, *const FORMATETC, *mut FORMATETC) -> HRESULT,
    set: unsafe extern "system" fn(*mut Data, *const FORMATETC, *mut STGMEDIUM, BOOL) -> HRESULT,
    formats: unsafe extern "system" fn(*mut Data, u32, *mut *mut c_void) -> HRESULT,
    advise: unsafe extern "system" fn(
        *mut Data,
        *const FORMATETC,
        u32,
        *mut c_void,
        *mut u32,
    ) -> HRESULT,
    unadvise: unsafe extern "system" fn(*mut Data, u32) -> HRESULT,
    enum_advise: unsafe extern "system" fn(*mut Data, *mut *mut c_void) -> HRESULT,
}

pub struct Staged {
    pub folder: PathBuf,
    pub files: Vec<PathBuf>,
}

impl Drop for Staged {
    fn drop(&mut self) {
        crate::transfer::remove_staging(&self.folder);
    }
}

pub unsafe fn drag_files(
    owner: HWND,
    prepare: impl Fn() -> Option<Staged> + 'static,
) -> io::Result<Outcome> {
    let offer = Offer::create()?;
    let object = Box::into_raw(Box::new(Outgoing {
        vtable: &OUTGOING,
        peer_id: offer.id,
        requested_peer: false.into(),
        references: 1.into(),
        staged: RefCell::new(None),
        prepare: Box::new(prepare),
    }));
    let mut effect = DROPEFFECT_NONE;
    let hr = SHDoDragDrop(
        owner,
        object.cast(),
        null_mut(),
        DROPEFFECT_COPY,
        &mut effect,
    );
    let peer = (*object).requested_peer.get();
    release_outgoing(object.cast());
    if hr < 0 {
        Err(std::io::Error::from_raw_os_error(hr))
    } else if hr != DRAGDROP_S_DROP || effect & DROPEFFECT_COPY == 0 {
        Ok(Outcome::Cancelled)
    } else if peer {
        check_process(&offer.pipe, false)?;
        Ok(Outcome::Peer(offer.pipe))
    } else {
        Ok(Outcome::Explorer)
    }
}

unsafe extern "system" fn query_outgoing(
    this: *mut c_void,
    id: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    *out = null_mut();
    let id = &*id;
    if id.data2 == 0
        && id.data3 == 0
        && id.data4 == [0xc0, 0, 0, 0, 0, 0, 0, 0x46]
        && matches!(id.data1, 0 | 0x10e)
    {
        *out = this;
        add_outgoing(this);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn add_outgoing(this: *mut c_void) -> u32 {
    let refs = &(*this.cast::<Outgoing>()).references;
    refs.set(refs.get() + 1);
    refs.get()
}

unsafe extern "system" fn release_outgoing(this: *mut c_void) -> u32 {
    let object = this.cast::<Outgoing>();
    let count = (*object).references.get() - 1;
    if count == 0 {
        std::mem::drop(Box::from_raw(object));
    } else {
        (*object).references.set(count);
    }
    count
}

unsafe extern "system" fn query_outgoing_format(_: *mut Data, format: *const FORMATETC) -> HRESULT {
    let requested = &*format;
    let available = file_format();
    if requested.cfFormat != available.cfFormat && requested.cfFormat != peer_format().cfFormat {
        DV_E_FORMATETC
    } else if requested.dwAspect != available.dwAspect {
        DV_E_DVASPECT
    } else if requested.lindex != -1 {
        DV_E_LINDEX
    } else if requested.tymed & available.tymed == 0 {
        DV_E_TYMED
    } else {
        S_OK
    }
}

unsafe extern "system" fn get_outgoing(
    data: *mut Data,
    format: *const FORMATETC,
    out: *mut STGMEDIUM,
) -> HRESULT {
    let status = query_outgoing_format(data, format);
    if status != S_OK {
        return status;
    }
    *out = STGMEDIUM::default();
    let object = &*data.cast::<Outgoing>();
    if (*format).cfFormat == peer_format().cfFormat {
        let handle = GlobalAlloc(GHND, 16);
        if handle.is_null() {
            return E_OUTOFMEMORY;
        }
        let ptr = GlobalLock(handle);
        if ptr.is_null() {
            GlobalFree(handle);
            return E_OUTOFMEMORY;
        }
        ptr.cast::<u128>().write_unaligned(object.peer_id);
        GlobalUnlock(handle);
        (*out).tymed = TYMED_HGLOBAL as u32;
        (*out).u.hGlobal = handle;
        object.requested_peer.set(true);
        return S_OK;
    }
    // Shell windows can probe CF_HDROP before the user reaches the peer.
    // Materialize the Explorer copy only after the mouse button is released.
    if GetAsyncKeyState(VK_LBUTTON as i32) < 0 {
        const E_PENDING: HRESULT = 0x8000000A_u32 as _;
        return E_PENDING;
    }
    let Ok(mut staged) = object.staged.try_borrow_mut() else {
        return E_ABORT;
    };
    let Some(staged) = staged.get_or_insert_with(|| (object.prepare)()) else {
        return E_ABORT;
    };
    let mut names = Vec::new();
    for path in &staged.files {
        let path = path.as_os_str();
        let name: Vec<_> = path.encode_wide().collect();
        // canonicalize uses the verbatim prefix, which Shell PIDLs may reject.
        if let Some(unc) = name.strip_prefix(&[92, 92, 63, 92, 85, 78, 67, 92]) {
            names.extend_from_slice(&[92, 92]);
            names.extend_from_slice(unc);
        } else {
            names.extend_from_slice(name.strip_prefix(&[92, 92, 63, 92]).unwrap_or(&name));
        }
        names.push(0);
    }
    names.push(0);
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
    (*out).tymed = TYMED_HGLOBAL as u32;
    (*out).u.hGlobal = handle;
    S_OK
}

static OUTGOING: OutgoingVtable = OutgoingVtable {
    base: DataVtable {
        query: query_outgoing,
        add: add_outgoing,
        release: release_outgoing,
        get: get_outgoing,
        get_here,
        query_get: query_outgoing_format,
    },
    canonical,
    set: set_data,
    formats: enum_formats,
    advise,
    unadvise,
    enum_advise,
};

unsafe extern "system" fn get_here(
    _: *mut Data,
    _: *const FORMATETC,
    _: *mut STGMEDIUM,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn canonical(
    _: *mut Data,
    _: *const FORMATETC,
    out: *mut FORMATETC,
) -> HRESULT {
    (*out).ptd = null_mut();
    DATA_S_SAMEFORMATETC
}

unsafe extern "system" fn set_data(
    _: *mut Data,
    _: *const FORMATETC,
    _: *mut STGMEDIUM,
    _: BOOL,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn advise(
    _: *mut Data,
    _: *const FORMATETC,
    _: u32,
    _: *mut c_void,
    _: *mut u32,
) -> HRESULT {
    OLE_E_ADVISENOTSUPPORTED
}

unsafe extern "system" fn unadvise(_: *mut Data, _: u32) -> HRESULT {
    OLE_E_ADVISENOTSUPPORTED
}

unsafe extern "system" fn enum_advise(_: *mut Data, _: *mut *mut c_void) -> HRESULT {
    OLE_E_ADVISENOTSUPPORTED
}

unsafe extern "system" fn enum_formats(
    _: *mut Data,
    direction: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    *out = null_mut();
    if direction == DATADIR_GET as u32 {
        SHCreateStdEnumFmtEtc(2, [file_format(), peer_format()].as_ptr(), out)
    } else {
        E_NOTIMPL
    }
}

impl Staged {
    pub fn create(base: &Path, names: &[crate::remote::Entry]) -> crate::remote::Result<Self> {
        let parent = base.join("drag");
        std::fs::create_dir_all(&parent)?;
        let folder = parent.join(format!(
            "{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let files = names
            .iter()
            .map(|entry| crate::transfer::local_child(&folder, &entry.name))
            .collect::<crate::remote::Result<_>>()?;
        std::fs::create_dir(&folder)?;
        Ok(Self { folder, files })
    }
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

fn peer_format() -> FORMATETC {
    static FORMAT: std::sync::OnceLock<u16> = std::sync::OnceLock::new();
    FORMATETC {
        cfFormat: *FORMAT.get_or_init(|| unsafe {
            RegisterClipboardFormatW(windows_sys::w!("SftPier.Transfer.v1")) as u16
        }),
        ..file_format()
    }
}

unsafe extern "system" fn enter(
    target: *mut Target,
    data: *mut Data,
    keys: u32,
    point: POINT,
    effect: *mut u32,
) -> HRESULT {
    (*target).accepts.set(
        !data.is_null()
            && (((*(*data).vtable).query_get)(data, &peer_format()) == S_OK
                || ((*(*data).vtable).query_get)(data, &file_format()) == S_OK),
    );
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
    let peer = ((*(*data).vtable).query_get)(data, &peer_format()) == S_OK;
    let format = if peer { peer_format() } else { file_format() };
    if ((*(*data).vtable).get)(data, &format, &mut medium) < 0 {
        return S_OK;
    }
    let mut files = Files {
        paths: Vec::new(),
        point,
        peer: None,
    };
    if medium.tymed == TYMED_HGLOBAL as u32 && peer {
        match Offer::accept(medium.u.hGlobal) {
            Ok(pipe) => files.peer = Some(pipe),
            Err(e) => crate::win::error((*target).window, &e.to_string()),
        }
    } else if medium.tymed == TYMED_HGLOBAL as u32 {
        let handle = medium.u.hGlobal;
        files.paths = (0..DragQueryFileW(handle, u32::MAX, null_mut(), 0))
            .filter_map(|i| {
                let n = DragQueryFileW(handle, i, null_mut(), 0);
                let mut path = vec![0; n as usize + 1];
                let actual = DragQueryFileW(handle, i, path.as_mut_ptr(), n + 1);
                (actual > 0).then(|| PathBuf::from(OsString::from_wide(&path[..actual as usize])))
            })
            .collect();
    }
    ReleaseStgMedium(&mut medium);
    if (files.peer.is_some() || !files.paths.is_empty())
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
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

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
                        peer: incoming.peer.take(),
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
                get_here,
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
