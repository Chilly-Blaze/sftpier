//! The list scrolls inside a stationary, clickable white surface. The
//! remainder of a partial row belongs to its bottom margin.
use super::{Controls, Placement, scale};
use crate::ui::rows::row_bounds;
use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::LVM_GETTOPINDEX, WindowsAndMessaging::*},
};

impl Controls {
    pub(in crate::ui) unsafe fn list_bounds(&self) -> RECT {
        let mut area = self.surface.get();
        MapWindowPoints(
            GetParent(self.list),
            null_mut(),
            (&mut area as *mut RECT).cast(),
            2,
        );
        area
    }

    pub(super) unsafe fn list_placement(&self) -> Placement {
        let area = self.surface.get();
        let side = scale(self.list, 12);
        let width = (area.right - area.left - 2 * side).max(1);
        let mut height = (area.bottom - area.top - scale(self.list, 18)).max(1);
        let first = SendMessageW(self.list, LVM_GETTOPINDEX, 0, 0) as usize;
        if let Some(row) = row_bounds(self.list, first)
            && row.bottom > row.top
            && row.bottom <= height
        {
            height -= (height - row.top) % (row.bottom - row.top);
        }
        (self.list, area.left + side, area.top, width, height)
    }

    // On first layout the control may not have any rows to measure yet.
    pub(in crate::ui) unsafe fn fit_rows(&self) {
        let (_, _, _, width, height) = self.list_placement();
        let mut current = RECT::default();
        GetWindowRect(self.list, &mut current);
        if current.bottom - current.top != height {
            SetWindowPos(
                self.list,
                null_mut(),
                0,
                0,
                width,
                height,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            super::invalidate(GetParent(self.list));
        }
    }
}
