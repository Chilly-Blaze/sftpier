use super::{
    BOTTOM, BUTTONS, CLOSE, COPY_ALL, FIND, NEXT, OPEN, PREVIOUS, RESET, RIGHT, TRIM, View,
    shell::Size,
};
use crate::win::*;
use std::{num::NonZeroU16, ptr::null_mut};
use vt100::{Cell, Color};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::*, WindowsAndMessaging::*},
};

const PAPER: u32 = rgb(0xff, 0xfd, 0xfe);
const HEADER: u32 = rgb(0xfd, 0xf0, 0xf4);
const ACCENT: u32 = rgb(0x9c, 0x3a, 0x60);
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

pub(super) struct Fonts {
    pub size: i32,
    pub width: i32,
    pub height: i32,
    pub left: i32,
    pub top: i32,
    pub title: HFONT,
    counter: HFONT,
    faces: [HFONT; 4],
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
        let dc = GetDC(hwnd);
        let old = SelectObject(dc, faces[0]);
        let mut extent = SIZE::default();
        GetTextExtentPoint32W(dc, wide("M").as_ptr(), 1, &mut extent);
        SelectObject(dc, old);
        ReleaseDC(hwnd, dc);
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

unsafe fn rounded(dc: HDC, rect: RECT, radius: i32, bg: u32, border: u32) {
    let pen = CreatePen(PS_SOLID, 1, border);
    let brush = CreateSolidBrush(bg);
    let old_pen = SelectObject(dc, pen);
    let old_brush = SelectObject(dc, brush);
    RoundRect(
        dc,
        rect.left,
        rect.top,
        rect.right,
        rect.bottom,
        radius,
        radius,
    );
    SelectObject(dc, old_pen);
    SelectObject(dc, old_brush);
    DeleteObject(brush);
    DeleteObject(pen);
}

unsafe fn prompt(dc: HDC, hwnd: HWND, x: i32, y: i32) {
    let s = |n| scale(hwnd, n);
    let pen = CreatePen(PS_SOLID, s(2), ACCENT);
    let old = SelectObject(dc, pen);
    MoveToEx(dc, x, y - s(5), null_mut());
    LineTo(dc, x + s(5), y);
    LineTo(dc, x, y + s(5));
    MoveToEx(dc, x + s(8), y + s(5), null_mut());
    LineTo(dc, x + s(15), y + s(5));
    SelectObject(dc, old);
    DeleteObject(pen);
}

pub(crate) unsafe fn draw_button(item: &DRAWITEMSTRUCT) {
    let hwnd = item.hwndItem;
    let s = |n| scale(hwnd, n);
    let dc = item.hDC;
    let mut rect = item.rcItem;
    let x = rect.right / 2;
    let y = rect.bottom / 2;
    let pressed = item.itemState & (ODS_SELECTED | ODS_FOCUS) != 0;
    let id = item.CtlID as u16;
    if id == OPEN {
        fill(dc, &rect, CANVAS);
        rounded(
            dc,
            rect,
            s(9),
            if pressed { BLUSH } else { PANEL },
            if pressed { ROSE } else { BORDER },
        );
        prompt(dc, hwnd, x - s(28), y);
        rect.left += s(24);
        let font = SendMessageW(hwnd, WM_GETFONT, 0, 0) as HFONT;
        paint_text(
            dc,
            &mut rect,
            "终端",
            font,
            INK,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        return;
    }
    let active = GetWindowLongPtrW(hwnd, GWLP_USERDATA) != 0;
    let ink = if active || pressed { ACCENT } else { MUTED };
    fill(dc, &rect, HEADER);
    if active || pressed {
        rounded(
            dc,
            rect,
            s(8),
            rgb(0xf8, 0xda, 0xe4),
            if pressed { ROSE } else { rgb(0xf8, 0xda, 0xe4) },
        );
    }
    let pen = CreatePen(PS_SOLID, s(1), ink);
    let old = SelectObject(dc, pen);
    let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
    if id == FIND {
        Ellipse(dc, x - s(7), y - s(7), x + s(4), y + s(4));
        MoveToEx(dc, x + s(2), y + s(2), null_mut());
        LineTo(dc, x + s(8), y + s(8));
    } else if id == PREVIOUS || id == NEXT {
        let dy = if id == PREVIOUS { s(3) } else { -s(3) };
        MoveToEx(dc, x - s(6), y + dy, null_mut());
        LineTo(dc, x, y - dy);
        LineTo(dc, x + s(6), y + dy);
    } else if id == CLOSE {
        for dx in [-s(5), s(5)] {
            MoveToEx(dc, x - dx, y - s(5), null_mut());
            LineTo(dc, x + dx, y + s(5));
        }
    } else if id == COPY_ALL {
        MoveToEx(dc, x - s(4), y + s(4), null_mut());
        LineTo(dc, x - s(7), y + s(4));
        LineTo(dc, x - s(7), y - s(7));
        LineTo(dc, x + s(3), y - s(7));
        LineTo(dc, x + s(3), y - s(4));
        RoundRect(dc, x - s(4), y - s(4), x + s(7), y + s(8), s(3), s(3));
    } else if id == TRIM {
        for sign in [-1, 1] {
            let cy = y + sign * s(4);
            Ellipse(dc, x - s(8), cy - s(3), x - s(2), cy + s(3));
            MoveToEx(dc, x - s(3), y + sign * s(2), null_mut());
            LineTo(dc, x + s(8), y - sign * s(6));
        }
    } else if id == RESET {
        Arc(
            dc,
            x - s(7),
            y - s(7),
            x + s(7),
            y + s(7),
            x - s(7),
            y + s(3),
            x - s(7),
            y - s(3),
        );
        MoveToEx(dc, x - s(7), y - s(7), null_mut());
        LineTo(dc, x - s(7), y - s(2));
        LineTo(dc, x - s(1), y - s(2));
    } else if id == RIGHT || id == BOTTOM {
        let edge = RECT {
            left: x - s(8),
            right: x + s(8),
            top: y - s(6),
            bottom: y + s(6),
        };
        RoundRect(dc, edge.left, edge.top, edge.right, edge.bottom, s(3), s(3));
        let mut inset = edge;
        InflateRect(&mut inset, -s(2), -s(2));
        if id == RIGHT {
            inset.left = x + s(2);
        } else {
            inset.top = y + s(1);
        }
        fill(dc, &inset, ink);
    } else {
        MoveToEx(dc, x - s(6), y, null_mut());
        LineTo(dc, x + s(6), y);
    }
    SelectObject(dc, old_brush);
    SelectObject(dc, old);
    DeleteObject(pen);
}

pub(super) unsafe fn query_right(hwnd: HWND, width: i32) -> i32 {
    // Reserve enough width for both counters on a full 100,000-line log.
    width - scale(hwnd, if width >= scale(hwnd, 340) { 256 } else { 100 })
}

pub(super) struct Scrollbar {
    pub track: RECT,
    pub thumb: RECT,
    max: usize,
}

impl Scrollbar {
    pub fn position(&self, y: i32) -> usize {
        let travel = self.track.bottom - self.track.top - (self.thumb.bottom - self.thumb.top);
        let offset = (y - self.track.top).clamp(0, travel);
        (offset as usize * self.max + travel as usize / 2) / travel as usize
    }
}

impl View {
    pub(super) fn scrollbar(&self, rect: &RECT) -> Option<Scrollbar> {
        let (top, max) = self.viewport.range(&self.parser);
        let margin = self.fonts.left;
        let track = RECT {
            left: rect.right - margin,
            right: rect.right,
            top: self.fonts.top,
            bottom: rect.bottom - margin / 2,
        };
        let height = track.bottom - track.top;
        if max == 0 || height < margin || self.status().is_some() {
            return None;
        }
        let rows = usize::from(self.parser.screen().size().0.get());
        let size = (height as usize * rows / (rows + max)) as i32;
        let size = size.clamp((2 * margin).min(height / 2), height - 1);
        let y = track.top + ((height - size) as usize * top + max / 2).div_euclid(max) as i32;
        let thumb = RECT {
            left: track.left + margin / 4,
            right: track.right - margin / 4,
            top: y,
            bottom: y + size,
        };
        Some(Scrollbar { track, thumb, max })
    }

    pub(super) unsafe fn paint(&self, hwnd: HWND, target: HDC) {
        let mut rect = RECT::default();
        GetClientRect(hwnd, &mut rect);
        let dc = CreateCompatibleDC(target);
        if dc.is_null() {
            return;
        }
        let bitmap = CreateCompatibleBitmap(target, rect.right, rect.bottom);
        if bitmap.is_null() {
            DeleteDC(dc);
            return;
        }
        let old = SelectObject(dc, bitmap);
        self.render(hwnd, dc, rect);
        BitBlt(target, 0, 0, rect.right, rect.bottom, dc, 0, 0, SRCCOPY);
        SelectObject(dc, old);
        DeleteObject(bitmap);
        DeleteDC(dc);
    }

    unsafe fn render(&self, hwnd: HWND, dc: HDC, rect: RECT) {
        let s = |n| scale(hwnd, n);
        let fonts = &self.fonts;
        fill(dc, &rect, CANVAS);
        rounded(dc, rect, s(10), PAPER, BORDER);
        let saved = SaveDC(dc);
        IntersectClipRect(dc, 0, 0, rect.right, s(37));
        rounded(dc, rect, s(10), HEADER, BORDER);
        RestoreDC(dc, saved);
        fill(
            dc,
            &RECT {
                top: s(37),
                bottom: s(37) + 1,
                ..rect
            },
            BORDER,
        );
        let title_right = rect.right - s(32) * BUTTONS.len() as i32 - s(7);
        if let Some(search) = &self.search {
            let right = query_right(hwnd, rect.right);
            let missing = !search.scanning && search.count == 0 && !search.empty();
            let edge = if missing { FAILURE } else { ROSE };
            rounded(
                dc,
                RECT {
                    left: s(7),
                    top: s(5),
                    right,
                    bottom: s(32),
                },
                s(8),
                PANEL,
                edge,
            );
            if !search.empty() && right < rect.right - s(100) {
                let label = if search.scanning {
                    "…".to_owned()
                } else if missing {
                    "无匹配".to_owned()
                } else {
                    format!("{} / {}", search.index + 1, search.count)
                };
                paint_text(
                    dc,
                    &mut RECT {
                        left: right,
                        right: rect.right - s(96),
                        bottom: s(37),
                        ..rect
                    },
                    &label,
                    fonts.counter,
                    if missing { FAILURE } else { MUTED },
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                );
            }
        } else if title_right >= s(32) {
            prompt(dc, hwnd, s(13), s(18));
        }
        if self.search.is_none() && title_right >= s(77) {
            paint_text(
                dc,
                &mut RECT {
                    left: s(37),
                    right: title_right,
                    bottom: s(37),
                    ..rect
                },
                "终端",
                fonts.title,
                INK,
                DT_SINGLELINE | DT_VCENTER,
            );
        }
        let mut body = RECT {
            left: fonts.left,
            top: fonts.top,
            right: rect.right - fonts.left,
            bottom: rect.bottom - s(5),
        };
        if let Some((status, color)) = self.status() {
            paint_text(dc, &mut body, status, fonts.title, color, DT_WORDBREAK);
            return;
        }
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
        if let Some(bar) = self.scrollbar(&rect) {
            let rail = RECT {
                top: bar.track.top,
                bottom: bar.track.bottom,
                ..bar.thumb
            };
            let tint = if self.drag.is_some() {
                ROSE
            } else {
                rgb(0xe5, 0xa2, 0xb7)
            };
            rounded(dc, rail, s(6), HEADER, HEADER);
            rounded(dc, bar.thumb, s(6), tint, tint);
        }
    }
}
