//! Tokens de `specs/04-ui-design-system.md`.

use flux_protocol::{PluginTheme, screen::Color};
use gpui_kit::{Hsla, rgb};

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

pub const FONT_OPTIONS: &[FontOption] = &[
    FontOption {
        id: SYSTEM_FONT_KEY,
        label: "Sistema (Padrão)",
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
];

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
    pub acc: u32,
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
    pane: 0x000000,
    raise: 0x14161b,
    hover: 0x0c0d11,
    line: 0x1c1f26,
    focus: 0x2a2f3a,
    fg: 0xdfe3ea,
    mut_: 0x868d9b,
    acc: 0x5b9bff,
    warn: 0xf0ad4e,
    ok: 0x6cc58b,
    bad: 0xf07c84,
    skill: 0xc47fd9,
    sel: 0x24426e,
    ansi: [
        0x3a3d45, 0xe0787f, 0x86c28b, 0xe3a857, 0x7ea2e8, 0xb79be8, 0x6fc3c9, 0xc4c6cc, 0x6f727b,
        0xf09aa0, 0xa6d9aa, 0xf0c27e, 0x9fbcf2, 0xcdb8f2, 0x95d8dd, 0xf2f3f5,
    ],
};

pub const LIGHT: Theme = Theme {
    dark: false,
    bg: 0xeef3f8,
    pane: 0xffffff,
    raise: 0xe3eaf3,
    hover: 0xe8eef5,
    line: 0xd5deea,
    focus: 0xbac7d8,
    fg: 0x141a24,
    mut_: 0x566072,
    acc: 0x2563eb,
    warn: 0x8f5a06,
    ok: 0x17734a,
    bad: 0xb4303c,
    skill: 0x8a3fa6,
    sel: 0xc5d8fb,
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
