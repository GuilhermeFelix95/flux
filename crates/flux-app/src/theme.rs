//! Tokens de `specs/04-ui-design-system.md`.

use std::sync::LazyLock;

use flux_protocol::{PluginTheme, screen::Color, tr};
use gpui_kit::{BoxShadow, Hsla, point, px, rgb, rgba};

pub const UI_FONT: &str = "Geist";
pub const MONO_FONT: &str = "Geist Mono";
pub const MONO_SIZE: f32 = 12.5;
pub const LINE_HEIGHT: f32 = 20.;

pub const SYSTEM_FONT_KEY: &str = "system";
pub const FONT_SIZE_DEFAULT: f32 = 13.5;
pub const FONT_SIZE_MIN: f32 = 12.0;
pub const FONT_SIZE_MAX: f32 = 18.0;
pub const FONT_SIZE_STEP: f32 = 0.5;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FontOption {
    pub id: &'static str,
    pub label: &'static str,
}

pub static FONT_OPTIONS: LazyLock<[FontOption; 9]> = LazyLock::new(|| {
    [
        FontOption {
            id: SYSTEM_FONT_KEY,
            label: tr!("Sistema (Padrão)", "System (Default)"),
        },
        FontOption {
            id: "Inter",
            label: "Inter",
        },
        FontOption {
            id: "IBM Plex Sans",
            label: "IBM Plex Sans",
        },
        FontOption {
            id: "Roboto",
            label: "Roboto",
        },
        FontOption {
            id: "Noto Sans",
            label: "Noto Sans",
        },
        FontOption {
            id: "Ubuntu",
            label: "Ubuntu",
        },
        FontOption {
            id: "Cantarell",
            label: "Cantarell",
        },
        FontOption {
            id: "DejaVu Sans",
            label: "DejaVu Sans",
        },
        FontOption {
            id: "JetBrains Mono",
            label: "JetBrains Mono",
        },
    ]
});

/// Normaliza e limita o tamanho de fonte em `12.0..=18.0` px (passo `0.5`).
pub fn clamp_font_size(size: f32) -> f32 {
    if !size.is_finite() {
        return FONT_SIZE_DEFAULT;
    }
    ((size * 2.0).round() / 2.0).clamp(FONT_SIZE_MIN, FONT_SIZE_MAX)
}

/// Normaliza a chave de fonte para uma opção válida de `FONT_OPTIONS` (fallback `"system"`).
pub fn normalize_font_family(value: Option<&str>) -> String {
    let Some(raw) = value.map(str::trim).filter(|s| !s.is_empty()) else {
        return SYSTEM_FONT_KEY.to_owned();
    };
    FONT_OPTIONS
        .iter()
        .find(|opt| opt.id.eq_ignore_ascii_case(raw))
        .map_or_else(|| SYSTEM_FONT_KEY.to_owned(), |opt| opt.id.to_owned())
}

/// Retorna a família de fonte explícita quando diferente de `"system"`.
pub fn resolved_font_family(key: &str) -> Option<&str> {
    let trimmed = key.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(SYSTEM_FONT_KEY) {
        None
    } else {
        Some(trimmed)
    }
}

/// Cores que não mudam com o tema.
pub mod fixed {
    /// Texto sobre imagens e véus escuros.
    pub const ON_SCRIM: u32 = 0xffffff;
    /// Véus atrás de janelas e sobre imagens (RGBA).
    pub const SCRIM: u32 = 0x00000088;
    pub const SCRIM_STRONG: u32 = 0x000000cc;
}

/// Raios de borda.
pub mod radius {
    pub const SM: f32 = 6.;
    pub const MD: f32 = 9.;
    pub const LG: f32 = 12.;
    pub const XL: f32 = 18.;
}

/// Mistura duas cores RGB; `t` = 0 devolve `a`, 1 devolve `b`.
pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    [16, 8, 0].iter().fold(0, |out, shift| {
        let channel = |c: u32| ((c >> shift) & 0xff) as f32;
        out | (((channel(a) + (channel(b) - channel(a)) * t).round() as u32) << shift)
    })
}

/// Sombra curta que solta cartões e botões do fundo.
pub fn lift() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: rgba(0x0000_0024).into(),
        offset: point(px(0.), px(1.)),
        blur_radius: px(3.),
        spread_radius: px(0.),
        inset: false,
    }]
}

/// Medidas compartilhadas pelos componentes.
pub mod size {
    pub const CONTROL: f32 = 26.;
    pub const BUTTON: f32 = 30.;
    pub const ROW: f32 = 30.;
    pub const HEADER: f32 = 48.;
    pub const DOT: f32 = 6.;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Theme {
    pub dark: bool,
    pub bg: u32,
    pub pane: u32,
    pub raise: u32,
    pub hover: u32,
    pub line: u32,
    pub focus: u32,
    pub fg: u32,
    pub mut_: u32,
    /// Destaque de seleção e foco; neutro.
    pub acc: u32,
    /// Estado "trabalhando".
    pub info: u32,
    pub warn: u32,
    pub ok: u32,
    pub bad: u32,
    /// Skills e comandos `@`.
    pub skill: u32,
    /// Fundo do texto selecionado no terminal.
    pub sel: u32,
    ansi: [u32; 16],
}

pub const DARK: Theme = Theme {
    dark: true,
    bg: 0x000000,
    pane: 0x0e0e10,
    raise: 0x1a1a1e,
    hover: 0x151518,
    line: 0x222227,
    focus: 0x34343b,
    fg: 0xf2f2f3,
    mut_: 0x8e8e96,
    acc: 0xf2f2f3,
    info: 0x5b9bff,
    warn: 0xf0ad4e,
    ok: 0x6cc58b,
    bad: 0xf07c84,
    skill: 0xb4b4bc,
    sel: 0x3a3a42,
    ansi: [
        0x3a3d45, 0xe0787f, 0x86c28b, 0xe3a857, 0x7ea2e8, 0xb79be8, 0x6fc3c9, 0xc4c6cc, 0x6f727b,
        0xf09aa0, 0xa6d9aa, 0xf0c27e, 0x9fbcf2, 0xcdb8f2, 0x95d8dd, 0xf2f3f5,
    ],
};

pub const LIGHT: Theme = Theme {
    dark: false,
    bg: 0xededf0,
    pane: 0xffffff,
    raise: 0xececef,
    hover: 0xf4f4f6,
    line: 0xe3e3e7,
    focus: 0xc9c9d0,
    fg: 0x17171a,
    mut_: 0x5e5e66,
    acc: 0x17171a,
    info: 0x2563eb,
    warn: 0x8f5a06,
    ok: 0x17734a,
    bad: 0xb4303c,
    skill: 0x3f3f46,
    sel: 0xd6d6dc,
    ansi: [
        0x1c1d21, 0xb0363f, 0x1f7a4c, 0x94600c, 0x2f5cb8, 0x7a46b0, 0x14737a, 0x8b8e97, 0x686b74,
        0xc9454e, 0x2a915c, 0xab7114, 0x3d6fd0, 0x9159c9, 0x1b8a92, 0x4a4c53,
    ],
};

impl Theme {
    /// Tema de plugin: o que ele não define vem do escuro ou do claro.
    pub fn from_plugin(theme: &PluginTheme) -> Self {
        let mut out = if theme.dark { DARK } else { LIGHT };
        for (name, slot) in [
            ("bg", &mut out.bg),
            ("pane", &mut out.pane),
            ("raise", &mut out.raise),
            ("hover", &mut out.hover),
            ("line", &mut out.line),
            ("focus", &mut out.focus),
            ("fg", &mut out.fg),
            ("mut", &mut out.mut_),
            ("acc", &mut out.acc),
            ("info", &mut out.info),
            ("warn", &mut out.warn),
            ("ok", &mut out.ok),
            ("bad", &mut out.bad),
            ("skill", &mut out.skill),
        ] {
            if let Some(color) = theme.colors.get(name) {
                *slot = *color;
            }
        }
        if let Ok(ansi) = <[u32; 16]>::try_from(theme.ansi.as_slice()) {
            out.ansi = ansi;
        }
        out
    }

    /// Fundo suave (RGBA) de uma cor de estado.
    pub fn tint(&self, color: u32) -> u32 {
        (color << 8) | 0x1c
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_theme_overrides_only_what_it_defines() {
        let theme = Theme::from_plugin(&PluginTheme {
            id: "x".into(),
            name: "X".into(),
            dark: false,
            colors: [("acc".to_owned(), 0x123456)].into(),
            ansi: Vec::new(),
            background_image: None,
            background_opacity: None,
            background_stamp: 0,
        });
        assert_eq!(
            theme,
            Theme {
                acc: 0x123456,
                ..LIGHT
            }
        );
    }

    #[test]
    fn font_size_clamps_and_rounds_to_half_pixel() {
        assert_eq!(clamp_font_size(8.0), FONT_SIZE_MIN);
        assert_eq!(clamp_font_size(12.0), 12.0);
        assert_eq!(clamp_font_size(13.3), 13.5);
        assert_eq!(clamp_font_size(14.0), 14.0);
        assert_eq!(clamp_font_size(24.0), FONT_SIZE_MAX);
        assert_eq!(clamp_font_size(f32::NAN), FONT_SIZE_DEFAULT);
        assert_eq!(clamp_font_size(f32::INFINITY), FONT_SIZE_DEFAULT);
    }

    #[test]
    fn font_family_normalizes_to_known_options() {
        assert!(FONT_OPTIONS.len() >= 9);
        assert_eq!(normalize_font_family(None), SYSTEM_FONT_KEY);
        assert_eq!(normalize_font_family(Some("")), SYSTEM_FONT_KEY);
        assert_eq!(normalize_font_family(Some("  ")), SYSTEM_FONT_KEY);
        assert_eq!(normalize_font_family(Some("system")), SYSTEM_FONT_KEY);
        assert_eq!(normalize_font_family(Some("inter")), "Inter");
        assert_eq!(
            normalize_font_family(Some("  JetBrains Mono  ")),
            "JetBrains Mono"
        );
        assert_eq!(
            normalize_font_family(Some("Fonte Inexistente")),
            SYSTEM_FONT_KEY
        );
        assert_eq!(resolved_font_family(SYSTEM_FONT_KEY), None);
        assert_eq!(resolved_font_family("Roboto"), Some("Roboto"));
    }
}
