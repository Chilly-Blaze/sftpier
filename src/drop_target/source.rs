//! IDataObject exposes the cheap peer ID immediately. File paths require
//! one download, delayed until the user releases the mouse over Explorer.
use super::{
    Staged,
    com::{DATA_OBJECT, Data, DataVtable, Object},
    medium::{self, Format},
    pipe::Offer,
};
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    fs::File,
    io,
    ptr::null_mut,
};
use windows_sys::{
    Win32::{
        Foundation::*,
        System::{Com::*, Ole::*},
        UI::{
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON},
            Shell::{SHCreateStdEnumFmtEtc, SHDoDragDrop},
        },
    },
    core::{BOOL, HRESULT},
};

pub enum Outcome {
    Cancelled,
    Explorer,
    Peer(File),
}

type Outgoing = Object<OutgoingVtable, Source, DATA_OBJECT>;

struct Source {
    peer_id: u128,
    requested_peer: Cell<bool>,
    preparation: RefCell<Preparation>,
}

enum Preparation {
    Pending(Box<dyn FnOnce() -> Option<Staged>>),
    Ready(Staged),
    Failed,
}

impl Preparation {
    fn files(&mut self) -> Option<&Staged> {
        *self = match std::mem::replace(self, Self::Failed) {
            Self::Pending(prepare) => Self::Ready(prepare()?),
            cached => cached,
        };
        match self {
            Self::Ready(stage) => Some(stage),
            _ => None,
        }
    }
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

pub(crate) unsafe fn drag_files(
    owner: HWND,
    prepare: impl FnOnce() -> Option<Staged> + 'static,
) -> io::Result<Outcome> {
    let offer = Offer::create()?;
    let source = Source {
        peer_id: offer.id,
        requested_peer: Cell::new(false),
        preparation: RefCell::new(Preparation::Pending(Box::new(prepare))),
    };
    let object = Box::into_raw(Box::new(Outgoing::new(&OUTGOING, source)));
    let mut effect = DROPEFFECT_NONE;
    let hr = SHDoDragDrop(
        owner,
        object.cast(),
        null_mut(),
        DROPEFFECT_COPY,
        &mut effect,
    );
    let source = &(*object).state;
    let peer = source.requested_peer.get();
    // A shell extension can retain the IDataObject. Keep completed files alive,
    // but never start a download after the window regained control.
    if matches!(*source.preparation.borrow(), Preparation::Pending(_)) {
        source.preparation.replace(Preparation::Failed);
    }
    Outgoing::release(object.cast());
    if hr < 0 {
        Err(io::Error::from_raw_os_error(hr))
    } else if hr != DRAGDROP_S_DROP || effect & DROPEFFECT_COPY == 0 {
        Ok(Outcome::Cancelled)
    } else if peer {
        offer.connected().map(Outcome::Peer)
    } else {
        Ok(Outcome::Explorer)
    }
}

unsafe extern "system" fn query_outgoing_format(_: *mut Data, format: *const FORMATETC) -> HRESULT {
    Format::requested(format).err().unwrap_or(S_OK)
}

unsafe extern "system" fn get_outgoing(
    data: *mut Data,
    format: *const FORMATETC,
    out: *mut STGMEDIUM,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    *out = STGMEDIUM::default();
    let kind = match Format::requested(format) {
        Ok(kind) => kind,
        Err(hr) => return hr,
    };
    let source = &(*data.cast::<Outgoing>()).state;
    let block = match kind {
        Format::Peer => medium::encode_id(source.peer_id),
        Format::Files => {
            // Some shell windows probe CF_HDROP while the drag is in flight.
            if GetAsyncKeyState(VK_LBUTTON as i32) < 0 {
                const E_PENDING: HRESULT = 0x8000000A_u32 as _;
                return E_PENDING;
            }
            let Ok(mut preparation) = source.preparation.try_borrow_mut() else {
                return E_ABORT;
            };
            let Some(stage) = preparation.files() else {
                return E_ABORT;
            };
            medium::encode_files(&stage.files)
        }
    };
    let Some(block) = block else {
        return E_OUTOFMEMORY;
    };
    medium::publish(&mut *out, block);
    if kind == Format::Peer {
        source.requested_peer.set(true);
    }
    S_OK
}

static OUTGOING: OutgoingVtable = OutgoingVtable {
    base: DataVtable {
        query: Outgoing::query,
        add: Outgoing::add,
        release: Outgoing::release,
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
        SHCreateStdEnumFmtEtc(
            2,
            [Format::Files.descriptor(), Format::Peer.descriptor()].as_ptr(),
            out,
        )
    } else {
        E_NOTIMPL
    }
}

#[test]
fn repeated_requests_reuse_success_or_failure() {
    for succeed in [true, false] {
        let base = crate::test_support::sandbox().unwrap();
        let dir = base.clone();
        let mut preparation = Preparation::Pending(Box::new(move || {
            succeed.then(|| Staged::create(&dir, ["a"].into_iter()).unwrap())
        }));
        let first = preparation.files().map(|s| s.folder().to_path_buf());
        assert_eq!(first.is_some(), succeed);
        assert_eq!(first, preparation.files().map(|s| s.folder().to_path_buf()));
        drop(preparation);
        assert!(first.is_none_or(|folder| !folder.exists()));
        std::fs::remove_dir_all(base).unwrap();
    }
}
