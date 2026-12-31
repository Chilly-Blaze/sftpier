use super::*;
use crate::{
    drop_target::{Payload, com::DataVtable, medium},
    win::Ole,
};
use std::{
    cell::RefCell,
    ffi::c_void,
    path::PathBuf,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{System::Com::*, UI::WindowsAndMessaging::*},
    core::GUID,
};

thread_local! {
    static RECEIVED: RefCell<Option<Event>> = const { RefCell::new(None) };
}

unsafe fn on_event(_: HWND, event: Event) -> bool {
    if matches!(event, Event::Drop { .. }) {
        RECEIVED.with(|slot| slot.replace(Some(event)));
    }
    true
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
    let paths = [r"C:\example\项目.txt", r"C:\example\目录"].map(PathBuf::from);
    let Some(block) = medium::encode_files(&paths) else {
        return E_OUTOFMEMORY;
    };
    medium::publish(&mut *result, block);
    S_OK
}

#[test]
fn native_drop_reads_multiple_unicode_paths() {
    unsafe {
        let _ole = Ole::init().unwrap();
        let class = "SftPier.Test.Drop";
        crate::win::register(class, Some(DefWindowProcW)).unwrap();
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
        let registered = Registration::register(hwnd, hwnd, on_event).unwrap();
        let mut target = target_for(hwnd, on_event);
        let data_vtable = DataVtable {
            query: data_query,
            add: data_ref,
            release: data_ref,
            get: data_get,
            get_here: data_get,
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
        let Event::Drop {
            point,
            payload: Payload::Paths(paths),
        } = received
        else {
            panic!("expected local paths")
        };
        assert_eq!((point.x, point.y), (34, 56));
        assert_eq!(
            paths,
            [
                PathBuf::from(r"C:\example\项目.txt"),
                PathBuf::from(r"C:\example\目录")
            ]
        );
        // We never negotiate a move, even when offered real paths.
        effect = DROPEFFECT_MOVE;
        (VTABLE.enter)(&mut target, &mut object, 0, point, &mut effect);
        assert_eq!(effect, DROPEFFECT_NONE);
        (VTABLE.drop)(&mut target, &mut object, 0, point, &mut effect);
        assert!(RECEIVED.with(|slot| slot.take()).is_none());
        std::mem::drop(registered);
        DestroyWindow(hwnd);
        UnregisterClassW(name.as_ptr(), crate::win::instance());
    }
}
