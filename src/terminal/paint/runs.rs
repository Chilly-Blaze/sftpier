//! Convert a screen row to clipped runs without allocating or calling GDI.
use super::PAPER;
use crate::{
    terminal::Position,
    win::{INK, MUTED, PANEL, blend, rgb},
};
use vt100::{Cell, Color, Screen};

pub(super) const MAX_UNITS: usize = 256;
const SELECTION: u32 = rgb(0xf6, 0xd5, 0xe3);
const MATCH: u32 = rgb(0xff, 0xe1, 0xa6);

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

#[derive(Default)]
pub(super) struct Highlights {
    pub selection: Option<(Position, Position)>,
    pub search: Option<(Position, Position)>,
}

impl Highlights {
    fn background(&self, pos: Position) -> Option<u32> {
        let covers = |(start, end)| start <= pos && pos <= end;
        if self.selection.is_some_and(covers) {
            Some(SELECTION)
        } else if self.search.is_some_and(covers) {
            Some(MATCH)
        } else {
            None
        }
    }
}

pub(super) struct Run<'a> {
    pub col: u16,
    pub width: u16,
    pub glyphs: &'a [u16],
    pub fixed_spacing: bool,
    pub face: usize,
    pub underline: bool,
    pub fg: u32,
    pub bg: u32,
}

pub(super) struct Row<'a> {
    screen: &'a Screen,
    highlights: &'a Highlights,
    row: u16,
    next: u16,
}

impl<'a> Row<'a> {
    pub fn new(screen: &'a Screen, highlights: &'a Highlights, row: u16) -> Self {
        Self {
            screen,
            highlights,
            row,
            next: 0,
        }
    }

    /// A blank cell still needs ink when selected, underlined or coloured.
    fn visible(&mut self) -> Option<(u16, &'a Cell, Option<u32>)> {
        while let Some(cell) = self.screen.cell(self.row, self.next) {
            let col = self.next;
            self.next += 1;
            if cell.is_wide_continuation() {
                continue;
            }
            let background = self.highlights.background((self.row, col));
            if background.is_some()
                || cell.has_contents()
                || cell.bgcolor() != Color::Default
                || cell.inverse()
                || cell.underline()
            {
                return Some((col, cell, background));
            }
        }
        None
    }

    /// Only single-byte ASCII cells map one-to-one to fixed advances. Let
    /// GDI shape a wide or combining glyph within its own clipping rectangle.
    pub fn next_run<'buf>(&mut self, buf: &'buf mut [u16; MAX_UNITS]) -> Option<Run<'buf>> {
        let (col, cell, background) = self.visible()?;
        let (fg, bg) = background.map_or_else(|| colors(cell), |bg| (INK, bg));
        let mut len = 0;
        for (slot, unit) in buf.iter_mut().zip(cell.contents().encode_utf16()) {
            *slot = unit;
            len += 1;
        }
        if cell.contents().len() == 1 {
            while len < buf.len()
                && let Some(other) = self.screen.cell(self.row, self.next)
                && other.contents().len() == 1
                && self.highlights.background((self.row, self.next)) == background
                && other.bold() == cell.bold()
                && other.italic() == cell.italic()
                && other.underline() == cell.underline()
                && (background.is_some() || colors(other) == (fg, bg))
            {
                buf[len] = u16::from(other.contents().as_bytes()[0]);
                len += 1;
                self.next += 1;
            }
        }
        Some(Run {
            col,
            width: self.next - col + u16::from(cell.is_wide()),
            glyphs: &buf[..len],
            fixed_spacing: self.next - col > 1,
            face: cell.bold() as usize + 2 * cell.italic() as usize,
            underline: cell.underline(),
            fg,
            bg,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(text: &str) -> vt100::Parser {
        let mut parser = vt100::Parser::new(1.try_into().unwrap(), 512.try_into().unwrap(), 0);
        parser.process(text.as_bytes());
        parser
    }

    #[test]
    fn wide_and_combining_glyphs_are_clipped_individually() {
        let parser = row("AB轻e\u{301}CD");
        let marks = Highlights::default();
        let mut line = Row::new(parser.screen(), &marks, 0);
        let mut buf = [0; MAX_UNITS];
        for (col, width, text, fixed) in [
            (0, 2, "AB", true),
            (2, 2, "轻", false),
            (4, 1, "e\u{301}", false),
            (5, 2, "CD", true),
        ] {
            let run = line.next_run(&mut buf).unwrap();
            assert_eq!((run.col, run.width, run.fixed_spacing), (col, width, fixed));
            assert_eq!(String::from_utf16(run.glyphs).unwrap(), text);
        }
        assert!(line.next_run(&mut buf).is_none());
    }

    #[test]
    fn selection_overrides_search_and_covers_empty_cells() {
        let parser = row("abcdef");
        let marks = Highlights {
            search: Some(((0, 1), (0, 4))),
            selection: Some(((0, 2), (0, 3))),
        };
        let mut line = Row::new(parser.screen(), &marks, 0);
        let mut buf = [0; MAX_UNITS];
        for (text, bg) in [
            ("a", PAPER),
            ("b", MATCH),
            ("cd", SELECTION),
            ("e", MATCH),
            ("f", PAPER),
        ] {
            let run = line.next_run(&mut buf).unwrap();
            assert_eq!(run.bg, bg);
            assert_eq!(String::from_utf16(run.glyphs).unwrap(), text);
        }
        let marks = Highlights {
            selection: Some(((0, 7), (0, 7))),
            search: None,
        };
        let mut line = Row::new(parser.screen(), &marks, 0);
        line.next_run(&mut buf).unwrap();
        let blank = line.next_run(&mut buf).unwrap();
        assert_eq!((blank.col, blank.bg), (7, SELECTION));
        assert!(blank.glyphs.is_empty());
    }

    #[test]
    fn a_run_stops_at_capacity_or_a_style_change() {
        let parser = row(&format!(
            "{}\x1b[1;3;4mstyle\x1b[31mred",
            "a".repeat(MAX_UNITS + 1)
        ));
        let marks = Highlights::default();
        let mut line = Row::new(parser.screen(), &marks, 0);
        let mut buf = [0; MAX_UNITS];
        assert_eq!(line.next_run(&mut buf).unwrap().glyphs.len(), MAX_UNITS);
        assert_eq!(line.next_run(&mut buf).unwrap().glyphs.len(), 1);
        let styled = line.next_run(&mut buf).unwrap();
        assert_eq!((styled.face, styled.underline, styled.width), (3, true, 5));
        let red = line.next_run(&mut buf).unwrap();
        assert_eq!((red.fg, red.width), (ANSI[1], 3));
        assert!(line.next_run(&mut buf).is_none());
    }
}
