//! COM interfaces used here are single-threaded apartment objects.
//! The first word is a vtable pointer. Only the last Release owns the Box.
use std::{cell::Cell, ffi::c_void, ptr::null_mut};
use windows_sys::{
    Win32::{
        Foundation::*,
        System::Com::{FORMATETC, STGMEDIUM},
    },
    core::{GUID, HRESULT},
};

pub(super) const DATA_OBJECT: u32 = 0x10e;
pub(super) const DROP_TARGET: u32 = 0x122;

#[repr(C)]
pub(super) struct Object<V: 'static, T, const IID: u32> {
    vtable: &'static V,
    references: Cell<u32>,
    pub(super) state: T,
}

impl<V: 'static, T, const IID: u32> Object<V, T, IID> {
    pub(super) fn new(vtable: &'static V, state: T) -> Self {
        Self {
            vtable,
            references: Cell::new(1),
            state,
        }
    }

    pub(super) unsafe extern "system" fn query(
        this: *mut c_void,
        id: *const GUID,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        *out = null_mut();
        if id.is_null() {
            return E_POINTER;
        }
        let id = &*id;
        if id.data2 != 0
            || id.data3 != 0
            || id.data4 != [0xc0, 0, 0, 0, 0, 0, 0, 0x46]
            || (id.data1 != 0 && id.data1 != IID)
        {
            return E_NOINTERFACE;
        }
        *out = this;
        Self::add(this);
        S_OK
    }

    pub(super) unsafe extern "system" fn add(this: *mut c_void) -> u32 {
        let refs = &(*this.cast::<Self>()).references;
        let count = refs.get() + 1;
        refs.set(count);
        count
    }

    pub(super) unsafe extern "system" fn release(this: *mut c_void) -> u32 {
        let object = this.cast::<Self>();
        let count = (*object).references.get() - 1;
        if count == 0 {
            drop(Box::from_raw(object));
        } else {
            (*object).references.set(count);
        }
        count
    }
}

pub(super) type Query =
    unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;
pub(super) type Ref = unsafe extern "system" fn(*mut c_void) -> u32;

#[repr(C)]
pub(super) struct DataVtable {
    pub query: Query,
    pub add: Ref,
    pub release: Ref,
    pub get: unsafe extern "system" fn(*mut Data, *const FORMATETC, *mut STGMEDIUM) -> HRESULT,
    pub get_here: unsafe extern "system" fn(*mut Data, *const FORMATETC, *mut STGMEDIUM) -> HRESULT,
    pub query_get: unsafe extern "system" fn(*mut Data, *const FORMATETC) -> HRESULT,
}

#[repr(C)]
pub(super) struct Data {
    pub vtable: *const DataVtable,
}

#[test]
fn query_retains_exactly_one_reference_until_last_release() {
    struct Count<'a>(&'a Cell<u32>);
    impl Drop for Count<'_> {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }
    type Test<'a> = Object<u8, Count<'a>, DATA_OBJECT>;
    let drops = Cell::new(0);
    let raw = Box::into_raw(Box::new(Test::new(&0, Count(&drops)))).cast();
    let mut id = GUID {
        data1: DROP_TARGET,
        data2: 0,
        data3: 0,
        data4: [0xc0, 0, 0, 0, 0, 0, 0, 0x46],
    };
    let mut out = null_mut();
    unsafe {
        assert_eq!(Test::query(raw, &id, &mut out), E_NOINTERFACE);
        assert!(out.is_null());
        id.data1 = DATA_OBJECT;
        assert_eq!(Test::query(raw, &id, &mut out), S_OK);
        assert_eq!(out, raw);
        assert_eq!(Test::release(out), 1);
        assert_eq!(drops.get(), 0);
        assert_eq!(Test::release(raw), 0);
        assert_eq!(drops.get(), 1);
    }
}
