//! IDropTarget negotiates a copy. A typed callback keeps file ownership
//! inside this apartment without passing Rust pointers through window messages.
use super::{
    Event,
    com::{DROP_TARGET, Data, Object, Query, Ref},
    medium::Format,
};
use std::cell::Cell;
use windows_sys::{
    Win32::{Foundation::*, System::Ole::*},
    core::HRESULT,
};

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

type Target = Object<Vtable, Destination, DROP_TARGET>;

type Callback = unsafe fn(HWND, Event) -> bool;

struct Destination {
    handler: Callback,
    accepts: Cell<bool>,
    window: HWND,
}

fn target_for(window: HWND, handler: Callback) -> Target {
    Target::new(
        &VTABLE,
        Destination {
            accepts: Cell::new(false),
            window,
            handler,
        },
    )
}

static VTABLE: Vtable = Vtable {
    query: Target::query,
    add: Target::add,
    release: Target::release,
    enter,
    over,
    leave,
    drop: receive,
};

pub struct Registration(HWND);
impl Registration {
    pub unsafe fn register(list: HWND, window: HWND, handler: Callback) -> std::io::Result<Self> {
        let target = Box::into_raw(Box::new(target_for(window, handler)));
        let hr = RegisterDragDrop(list, target.cast());
        Target::release(target.cast());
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

unsafe extern "system" fn enter(
    target: *mut Target,
    data: *mut Data,
    keys: u32,
    point: POINT,
    effect: *mut u32,
) -> HRESULT {
    (*target).state.accepts.set(Format::offered(data).is_some());
    over(target, keys, point, effect)
}

unsafe extern "system" fn over(
    target: *mut Target,
    _: u32,
    point: POINT,
    effect: *mut u32,
) -> HRESULT {
    let target = &(*target).state;
    let accepted = target.accepts.get()
        && *effect & DROPEFFECT_COPY != 0
        && (target.handler)(target.window, Event::Over(point));
    if !accepted {
        (target.handler)(target.window, Event::Leave);
    }
    *effect = if accepted {
        DROPEFFECT_COPY
    } else {
        DROPEFFECT_NONE
    };
    S_OK
}

unsafe extern "system" fn leave(target: *mut Target) -> HRESULT {
    (*target).state.accepts.set(false);
    let state = &(*target).state;
    (state.handler)(state.window, Event::Leave);
    S_OK
}

unsafe extern "system" fn receive(
    target: *mut Target,
    data: *mut Data,
    _: u32,
    point: POINT,
    effect: *mut u32,
) -> HRESULT {
    let destination = &(*target).state;
    let allowed = *effect & DROPEFFECT_COPY != 0 && destination.accepts.get();
    *effect = DROPEFFECT_NONE;
    leave(target);
    if !allowed {
        return S_OK;
    }
    let Some(format) = Format::offered(data) else {
        return S_OK;
    };
    match format.receive(data) {
        Ok(Some(payload)) => {
            if (destination.handler)(destination.window, Event::Drop { point, payload }) {
                *effect = DROPEFFECT_COPY;
            }
        }
        Ok(None) => {}
        Err(e) => crate::win::error(destination.window, &e.to_string()),
    }
    S_OK
}

#[cfg(test)]
mod tests;
