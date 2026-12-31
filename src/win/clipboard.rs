//! Own the movable block until Windows accepts it. Reading and publishing
//! take a short clipboard lease, allocation and encoding need no window.
use super::memory::{Global, with_lock};
use windows_sys::Win32::{
    Foundation::*,
    System::{DataExchange::*, Memory::GlobalSize, Ole::CF_UNICODETEXT},
};

pub unsafe fn read(hwnd: HWND) -> Option<String> {
    Clipboard::open(hwnd)?.text()
}

pub unsafe fn write(hwnd: HWND, value: &str) -> bool {
    let units = super::wide(value);
    ClipboardText::new(units.len(), units.into_iter()).is_some_and(|text| text.publish(hwnd))
}

struct Clipboard;
impl Clipboard {
    unsafe fn open(hwnd: HWND) -> Option<Self> {
        if OpenClipboard(hwnd) != 0 {
            Some(Self)
        } else {
            None
        }
    }

    unsafe fn text(&self) -> Option<String> {
        let handle = GetClipboardData(CF_UNICODETEXT.into());
        if handle.is_null() {
            return None;
        }
        with_lock(handle, |data| {
            let units = std::slice::from_raw_parts(data.cast::<u16>(), GlobalSize(handle) / 2);
            let end = units.iter().position(|&c| c == 0).unwrap_or(units.len());
            String::from_utf16_lossy(&units[..end])
        })
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

pub struct ClipboardText(Global);
impl ClipboardText {
    pub fn new(length: usize, units: impl Iterator<Item = u16>) -> Option<Self> {
        if length <= 1 {
            return None;
        }
        Global::new(length.checked_mul(2)?, |data| unsafe {
            // GHND zero-fills the final NUL and any unused space.
            let output = std::slice::from_raw_parts_mut(data.cast::<u16>(), length - 1);
            for (unit, value) in output.iter_mut().zip(units) {
                *unit = value;
            }
        })
        .map(Self)
    }

    pub unsafe fn publish(self, hwnd: HWND) -> bool {
        let Some(_clipboard) = Clipboard::open(hwnd) else {
            return false;
        };
        if EmptyClipboard() == 0
            || SetClipboardData(CF_UNICODETEXT.into(), self.0.handle()).is_null()
        {
            return false;
        }
        self.0.into_raw();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::wide;

    #[test]
    fn unicode_copy_owns_a_terminated_block_without_opening_the_system_clipboard() {
        assert!(ClipboardText::new(1, [0].into_iter()).is_none());
        let expected = wide("项目📁");
        let text = ClipboardText::new(expected.len(), expected.iter().copied()).unwrap();
        unsafe {
            with_lock(text.0.handle(), |p| {
                assert_eq!(
                    std::slice::from_raw_parts(p.cast::<u16>(), expected.len()),
                    expected
                );
            })
            .unwrap();
        }
    }
}
