//! Tokens de `specs/04-ui-design-system.md`.

use gpui_kit::{Hsla, rgb};
use luna_protocol::screen::Color;

pub const UI_FONT: &str = "Geist";
pub const MONO_FONT: &str = "Geist Mono";
pub const UI_SIZE: f32 = 13.;
pub const MONO_SIZE: f32 = 12.5;
pub const LINE_HEIGHT: f32 = 20.;

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub bg: u32,
    pub raise: u32,
    pub hover: u32,
    pub line: u32,
    pub focus: u32,
    pub fg: u32,
    pub mut_: u32,
    pub acc: u32,
    pub warn: u32,
    pub ok: u32,
    pub bad: u32,
    ansi: [u32; 16],
}

pub const DARK: Theme = Theme {
    dark: true,
    bg: 0x0e0f11,
    raise: 0x1d1f24,
    hover: 0x17181c,
    line: 0x262930,
    focus: 0x5876b8,
    fg: 0xd9dade,
    mut_: 0x7d808a,
    acc: 0x7ea2e8,
    warn: 0xe3a857,
    ok: 0x86c28b,
    bad: 0xe0787f,
    ansi: [
        0x3a3d45, 0xe0787f, 0x86c28b, 0xe3a857, 0x7ea2e8, 0xb79be8, 0x6fc3c9, 0xc4c6cc, 0x6f727b,
        0xf09aa0, 0xa6d9aa, 0xf0c27e, 0x9fbcf2, 0xcdb8f2, 0x95d8dd, 0xf2f3f5,
    ],
};

pub const LIGHT: Theme = Theme {
    dark: false,
    bg: 0xfbfbfc,
    raise: 0xececf0,
    hover: 0xf2f2f5,
    line: 0xdfe0e5,
    focus: 0x6d8fd8,
    fg: 0x1c1d21,
    mut_: 0x686b74,
    acc: 0x2f5cb8,
    warn: 0x94600c,
    ok: 0x1f7a4c,
    bad: 0xb0363f,
    ansi: [
        0x1c1d21, 0xb0363f, 0x1f7a4c, 0x94600c, 0x2f5cb8, 0x7a46b0, 0x14737a, 0x8b8e97, 0x686b74,
        0xc9454e, 0x2a915c, 0xab7114, 0x3d6fd0, 0x9159c9, 0x1b8a92, 0x4a4c53,
    ],
};

impl Theme {
    pub fn color(&self, color: Color) -> Hsla {
        let value = match color {
            Color::Rgb([r, g, b]) => u32::from_be_bytes([0, r, g, b]),
            Color::Indexed(i @ 0..=15) => self.ansi[usize::from(i)],
            // Cubo 6x6x6 e rampa de cinza do xterm.
            Color::Indexed(i @ 16..=231) => {
                let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
                let i = i - 16;
                u32::from_be_bytes([0, level(i / 36), level(i / 6 % 6), level(i % 6)])
            }
            Color::Indexed(i) => {
                let gray = 8 + 10 * (i - 232);
                u32::from_be_bytes([0, gray, gray, gray])
            }
        };
        rgb(value).into()
    }
}
