//! Ownership for window classes whose GWLP_USERDATA is dedicated to one T.
//! Modal forms borrow stack data and do not use this slot protocol.
use std::{cell::RefCell, rc::Rc};
use windows_sys::Win32::{Foundation::*, UI::WindowsAndMessaging::*};

/// # Safety
/// Called once on the owner thread of a new window. Its procedure must route
/// WM_NCDESTROY through `route` with the same T and never overwrite this slot.
pub(crate) unsafe fn attach<T: 'static>(hwnd: HWND, value: T) {
    debug_assert_eq!(GetWindowLongPtrW(hwnd, GWLP_USERDATA), 0);
    let owner = Rc::into_raw(Rc::new(RefCell::new(value)));
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, owner as isize);
}

/// # Safety
/// Use only on the owner thread with a window of the matching class. An
/// outstanding reference keeps T alive, but does not extend HWND validity.
pub(crate) unsafe fn get<T: 'static>(hwnd: HWND) -> Option<Rc<RefCell<T>>> {
    let owner = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<T>;
    if owner.is_null() {
        return None;
    }
    // No call into Windows between reading the slot and retaining the owner.
    Rc::increment_strong_count(owner);
    Some(Rc::from_raw(owner))
}

type Handler<T> = unsafe fn(&RefCell<T>, HWND, u32, WPARAM, LPARAM) -> Option<LRESULT>;

/// # Safety
/// Call from the matching window procedure with the original message.
/// Each frame owns a reference because DestroyWindow can run synchronously
/// from an inner dispatch. Clear the slot before running any destructors.
pub(crate) unsafe fn route<T: 'static>(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    handler: Handler<T>,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let owner = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *const RefCell<T>;
        if !owner.is_null() {
            drop(Rc::from_raw(owner));
        }
    } else if let Some(state) = get(hwnd)
        && let Some(result) = handler(&state, hwnd, msg, wp, lp)
    {
        return result;
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::{instance, register, wide};
    use std::{cell::Cell, ptr::null_mut};

    const CLASS: &str = "SftPier.Test.WindowState";

    struct Probe(Rc<Cell<usize>>);

    impl Drop for Probe {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    unsafe fn dispatch(
        state: &RefCell<Probe>,
        hwnd: HWND,
        msg: u32,
        _: WPARAM,
        _: LPARAM,
    ) -> Option<LRESULT> {
        match msg {
            WM_APP => {
                let state = state.borrow_mut();
                let nested = SendMessageW(hwnd, WM_APP + 1, 0, 0);
                let destroyed = DestroyWindow(hwnd) != 0;
                Some((nested == 1 && destroyed && state.0.get() == 0).into())
            }
            n if n == WM_APP + 1 => Some(state.try_borrow_mut().is_err().into()),
            _ => None,
        }
    }

    unsafe extern "system" fn window(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        route(hwnd, msg, wp, lp, dispatch)
    }

    #[test]
    fn nested_destruction_releases_the_state_after_the_outer_dispatch() -> std::io::Result<()> {
        unsafe {
            register(CLASS, Some(window))?;
            let hwnd = CreateWindowExW(
                0,
                wide(CLASS).as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                instance(),
                std::ptr::null(),
            );
            assert!(!hwnd.is_null());
            assert!(get::<Probe>(hwnd).is_none());
            let drops = Rc::new(Cell::new(0));
            attach(hwnd, Probe(drops.clone()));
            let result = SendMessageW(hwnd, WM_APP, 0, 0);
            assert_eq!(result, 1);
            assert_eq!(drops.get(), 1);
            assert_ne!(UnregisterClassW(wide(CLASS).as_ptr(), instance()), 0);
        }
        Ok(())
    }
}
