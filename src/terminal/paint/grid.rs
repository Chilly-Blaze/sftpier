//! Draw prepared runs and the live caret within a single GDI clip.
use super::{
    ACCENT, View,
    runs::{Highlights, MAX_UNITS, Row},
};
use crate::win::{fill, scale};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Input::KeyboardAndMouse::GetFocus, WindowsAndMessaging::SetCaretPos},
};

impl View {
    pub(super) unsafe fn draw_grid(&self, hwnd: HWND, dc: HDC, rect: RECT, body: RECT) {
        let fonts = &self.fonts;
        let screen = self.viewport.screen(&self.parser);
        let marks = Highlights {
            selection: self.selected(),
            search: self.search.as_ref().and_then(|s| s.highlight),
        };
        let pixel = scale(hwnd, 1);
        let underline = scale(hwnd, 2);
        let saved = SaveDC(dc);
        IntersectClipRect(dc, body.left, body.top, rect.right - 1, rect.bottom - 1);
        let mut glyphs = [0u16; MAX_UNITS];
        let advances = [fonts.width; MAX_UNITS];
        for row in 0..screen.size().0.get() {
            let y = body.top + i32::from(row) * fonts.height;
            let mut line = Row::new(screen, &marks, row);
            while let Some(run) = line.next_run(&mut glyphs) {
                let x = body.left + i32::from(run.col) * fonts.width;
                let cell_rect = RECT {
                    left: x,
                    top: y,
                    right: x + i32::from(run.width) * fonts.width,
                    bottom: y + fonts.height,
                };
                SetTextColor(dc, run.fg);
                SetBkColor(dc, run.bg);
                SelectObject(dc, fonts.faces[run.face]);
                ExtTextOutW(
                    dc,
                    x,
                    y + pixel,
                    ETO_OPAQUE | ETO_CLIPPED,
                    &cell_rect,
                    run.glyphs.as_ptr(),
                    run.glyphs.len() as u32,
                    if run.fixed_spacing {
                        advances.as_ptr()
                    } else {
                        std::ptr::null()
                    },
                );
                if run.underline {
                    fill(
                        dc,
                        &RECT {
                            top: cell_rect.bottom - underline,
                            bottom: cell_rect.bottom - pixel,
                            ..cell_rect
                        },
                        run.fg,
                    );
                }
            }
        }
        if !screen.hide_cursor() && self.parser.screen().scrollback() == 0 && GetFocus() == hwnd {
            let (row, col) = screen.cursor_position();
            let x = body.left + i32::from(col.min(screen.size().1.get() - 1)) * fonts.width;
            let y = body.top + i32::from(row) * fonts.height;
            fill(
                dc,
                &RECT {
                    left: x,
                    top: y,
                    right: x + underline,
                    bottom: y + fonts.height - underline,
                },
                ACCENT,
            );
            SetCaretPos(x, y);
        }
        RestoreDC(dc, saved);
    }
}
