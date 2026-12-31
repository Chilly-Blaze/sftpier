//! Font lifetimes and DPI-aware cell geometry.
use crate::{
    terminal::Size,
    win::{font, measure, scale, wide},
};
use std::num::NonZeroU16;
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*};

pub(in crate::terminal) struct Fonts {
    pub size: i32,
    pub width: i32,
    pub height: i32,
    pub left: i32,
    pub top: i32,
    pub title: HFONT,
    pub(super) counter: HFONT,
    pub(super) faces: [HFONT; 4],
}

impl Fonts {
    pub unsafe fn new(hwnd: HWND, size: i32) -> Self {
        let faces = std::array::from_fn(|i| {
            CreateFontW(
                -scale(hwnd, size),
                0,
                0,
                0,
                if i & 1 == 1 { FW_BOLD } else { FW_NORMAL } as i32,
                (i >> 1) as u32,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                FIXED_PITCH as u32,
                wide("Consolas").as_ptr(),
            )
        });
        let extent = measure(hwnd, faces[0], "M");
        Self {
            size,
            width: extent.cx.max(1),
            height: extent.cy.max(1) + scale(hwnd, 3),
            left: scale(hwnd, 12),
            top: scale(hwnd, 47),
            title: font(hwnd, 15, FW_SEMIBOLD as i32),
            counter: font(hwnd, 13, FW_NORMAL as i32),
            faces,
        }
    }

    pub fn grid(&self, rect: &RECT) -> Size {
        let dimension = |n: i32| NonZeroU16::new(n.clamp(1, 1024) as u16).unwrap();
        Size {
            cols: dimension(((rect.right - self.left * 2) / self.width).max(2)),
            rows: dimension((rect.bottom - self.top - self.left / 2) / self.height),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            for font in self.faces {
                DeleteObject(font);
            }
            DeleteObject(self.title);
            DeleteObject(self.counter);
        }
    }
}
