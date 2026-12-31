//! Compose the frame, title or search bar, terminal grid and scrollbar.
mod fonts;
mod grid;
mod icons;
mod runs;

use super::{
    View,
    toolbar::{BUTTONS, query_right},
};
use crate::win::*;
pub(super) use fonts::Fonts;
pub(crate) use icons::draw_button;
use icons::prompt;
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

const PAPER: u32 = rgb(0xff, 0xfd, 0xfe);
const HEADER: u32 = rgb(0xfd, 0xf0, 0xf4);
const ACCENT: u32 = rgb(0x9c, 0x3a, 0x60);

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
        buffered(target, rect, &mut |dc, bounds| {
            self.render(hwnd, dc, bounds)
        });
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
        self.draw_header(hwnd, dc, rect);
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
        self.draw_grid(hwnd, dc, rect, body);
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

    unsafe fn draw_header(&self, hwnd: HWND, dc: HDC, rect: RECT) {
        let s = |n| scale(hwnd, n);
        let fonts = &self.fonts;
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
            return;
        }
        let title_right = rect.right - s(32) * BUTTONS.len() as i32 - s(7);
        if title_right >= s(32) {
            prompt(dc, hwnd, s(13), s(18));
        }
        if title_right >= s(77) {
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
    }
}
