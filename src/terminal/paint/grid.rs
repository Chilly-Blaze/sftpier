//! Group adjacent ASCII cells of identical style into one GDI call.
//! A wide or combining glyph always receives its own clipping rectangle.
use super::{ACCENT, PAPER, View};
use crate::win::*;
use vt100::{Cell, Color};
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::SetCaretPos};

const ANSI: [u32; 16] = [
    rgb(36, 31, 40),
    rgb(166, 46, 74),
    rgb(28, 112, 86),
    rgb(148, 91, 20),
    rgb(54, 84, 157),
    rgb(129, 61, 139),
    rgb(16, 105, 126),
    rgb(224, 217, 222),
    rgb(116, 104, 114),
    rgb(199, 55, 80),
    rgb(19, 136, 92),
    rgb(183, 112, 18),
    rgb(66, 108, 199),
    rgb(171, 72, 156),
    rgb(16, 134, 150),
    rgb(255, 255, 255),
];

fn color(value: Color, default: u32) -> u32 {
    match value {
        Color::Default => default,
        Color::Rgb(r, g, b) => rgb(r.into(), g.into(), b.into()),
        Color::Idx(n @ 0..=15) => ANSI[n as usize],
        Color::Idx(n @ 16..=231) => {
            let n = n as u32 - 16;
            let level = |v| if v == 0 { 0 } else { 55 + v * 40 };
            rgb(level(n / 36), level(n / 6 % 6), level(n % 6))
        }
        Color::Idx(n) => {
            let gray = 8 + (n as u32 - 232) * 10;
            rgb(gray, gray, gray)
        }
    }
}

fn colors(cell: &Cell) -> (u32, u32) {
    let mut bg = color(cell.bgcolor(), PAPER);
    let mut fg = color(cell.fgcolor(), INK);
    // ANSI white and plain text on a dark highlight should remain legible
    // on the light canvas. Explicit RGB and 256-colour pairs pass through.
    if cell.bgcolor() == Color::Default && matches!(cell.fgcolor(), Color::Idx(7 | 15)) {
        fg = MUTED;
    } else if cell.fgcolor() == Color::Default
        && (bg & 255) * 3 + ((bg >> 8) & 255) * 6 + (bg >> 16) < 1400
    {
        fg = PANEL;
    }
    if cell.inverse() {
        std::mem::swap(&mut fg, &mut bg);
    }
    if cell.dim() {
        fg = blend(fg, bg, 0.35);
    }
    (fg, bg)
}

impl View {
    pub(super) unsafe fn draw_grid(&self, hwnd: HWND, dc: HDC, rect: RECT, body: RECT) {
        let fonts = &self.fonts;
        let s = |n| scale(hwnd, n);
        let screen = self.viewport.screen(&self.parser);
        let (rows, cols) = screen.size();
        let selection = self.selected();
        let highlight = self.search.as_ref().and_then(|s| s.highlight);
        let pixel = s(1);
        let underline = s(2);
        let saved = SaveDC(dc);
        IntersectClipRect(dc, body.left, body.top, rect.right - 1, rect.bottom - 1);
        let mut glyphs = [0u16; 256];
        let advances = [fonts.width; 256];
        for row in 0..rows.get() {
            let y = body.top + i32::from(row) * fonts.height;
            let background = |col| {
                let covers = |(start, end)| start <= (row, col) && (row, col) <= end;
                if selection.is_some_and(covers) {
                    Some(rgb(0xf6, 0xd5, 0xe3))
                } else if highlight.is_some_and(covers) {
                    Some(rgb(0xff, 0xe1, 0xa6))
                } else {
                    None
                }
            };
            let mut next = 0;
            while next < cols.get() {
                let col = next;
                next += 1;
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let selected = background(col);
                if selected.is_none()
                    && !cell.has_contents()
                    && cell.bgcolor() == Color::Default
                    && !cell.inverse()
                    && !cell.underline()
                {
                    continue;
                }
                let (fg, bg) = if let Some(bg) = selected {
                    (INK, bg)
                } else {
                    colors(cell)
                };
                let x = body.left + i32::from(col) * fonts.width;
                let mut len = 0;
                for (slot, unit) in glyphs.iter_mut().zip(cell.contents().encode_utf16()) {
                    *slot = unit;
                    len += 1;
                }
                // Batch ordinary log text into a single GDI call per style.
                // Wide and combining glyphs retain their own clipping cell.
                if cell.contents().len() == 1 {
                    while len < glyphs.len()
                        && let Some(other) = screen.cell(row, next)
                        && other.contents().len() == 1
                        && background(next) == selected
                        && other.bold() == cell.bold()
                        && other.italic() == cell.italic()
                        && other.underline() == cell.underline()
                        && (selected.is_some() || colors(other) == (fg, bg))
                    {
                        glyphs[len] = u16::from(other.contents().as_bytes()[0]);
                        len += 1;
                        next += 1;
                    }
                }
                let width = i32::from(next - col + u16::from(cell.is_wide())) * fonts.width;
                let cell_rect = RECT {
                    left: x,
                    top: y,
                    right: x + width,
                    bottom: y + fonts.height,
                };
                SetTextColor(dc, fg);
                SetBkColor(dc, bg);
                SelectObject(
                    dc,
                    fonts.faces[cell.bold() as usize + 2 * cell.italic() as usize],
                );
                ExtTextOutW(
                    dc,
                    x,
                    y + pixel,
                    ETO_OPAQUE | ETO_CLIPPED,
                    &cell_rect,
                    glyphs.as_ptr(),
                    len as u32,
                    if next - col > 1 {
                        advances.as_ptr()
                    } else {
                        std::ptr::null()
                    },
                );
                if cell.underline() {
                    fill(
                        dc,
                        &RECT {
                            top: cell_rect.bottom - underline,
                            bottom: cell_rect.bottom - pixel,
                            ..cell_rect
                        },
                        fg,
                    );
                }
            }
        }
        if !screen.hide_cursor() && self.parser.screen().scrollback() == 0 {
            let (row, col) = screen.cursor_position();
            let x = body.left + i32::from(col.min(cols.get() - 1)) * fonts.width;
            let y = body.top + i32::from(row) * fonts.height;
            if windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus() == hwnd {
                fill(
                    dc,
                    &RECT {
                        left: x,
                        top: y,
                        right: x + s(2),
                        bottom: y + fonts.height - s(2),
                    },
                    ACCENT,
                );
                SetCaretPos(x, y);
            }
        }
        RestoreDC(dc, saved);
    }
}
