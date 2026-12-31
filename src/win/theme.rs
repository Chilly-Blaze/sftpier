//! Shared colour palette for native windows and controls.
pub const CANVAS: u32 = rgb(0xff, 0xf9, 0xfa);
pub const PANEL: u32 = rgb(0xff, 0xff, 0xff);
pub const BORDER: u32 = rgb(0xf3, 0xd9, 0xe0);
pub const ROSE: u32 = rgb(0xd9, 0x6b, 0x8b);
pub const BLUSH: u32 = rgb(0xfc, 0xe8, 0xee);
pub const INK: u32 = rgb(0x2d, 0x22, 0x26);
pub const MUTED: u32 = rgb(0x7a, 0x66, 0x6d);
pub const STATUS_TEXT_SUCCESS: u32 = rgb(0x27, 0x74, 0x59);
pub const FAILURE: u32 = rgb(0xa7, 0x34, 0x48);

pub const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}

pub fn blend(from: u32, to: u32, amount: f32) -> u32 {
    let channel = |shift: u32| {
        let a = ((from >> shift) & 255) as f32;
        let b = ((to >> shift) & 255) as f32;
        ((a + (b - a) * amount).round() as u32) << shift
    };
    channel(0) | channel(8) | channel(16)
}
