//! Curvas e durações centralizadas de animação (100% GPUI nativo, 0% CPU em idle).

use std::time::Duration;

use gpui_kit::Animation;

/// Velocidade do app: as durações abaixo saem daqui. Mudar este número acelera ou
/// desacelera todas as aberturas e fechamentos juntos.
pub const BASE_MS: u64 = 500;

/// Aberturas em destaque: modais, cards, menus e configurações.
pub const DURATION_MS: u64 = BASE_MS;
/// Popovers: `@`, modelo, escudo, menu `+`, uso/quotas.
pub const POPOVER_MS: u64 = BASE_MS;
/// Overlays: paleta de comandos, perguntas, subagentes, review, avisos, configurações.
pub const OVERLAY_MS: u64 = BASE_MS;
/// Transições de palco: mensagem subindo pro chat, barra lateral.
pub const STAGE_MS: u64 = BASE_MS;
/// Painéis laterais e inferior: movimento contínuo, sem pressa e sem cauda longa.
pub const PANEL_MS: u64 = BASE_MS * 3 / 5;
/// Expandir um trecho dentro da própria tela: ações, pensamentos, subagente, imagem.
pub const REVEAL_MS: u64 = BASE_MS * 13 / 25;
/// Fechar responde na hora: o que o usuário dispensou não pode demorar a sumir.
pub const CLOSE_MS: u64 = BASE_MS * 3 / 10;

/// Texto do agente surgindo enquanto chega; segue o ritmo do fluxo, não o da interface.
pub const STREAM_FADE_MS: u64 = 600;

/// Suavidade da rolagem da roda: tempo para andar ~63% do passo (95% no triplo).
pub const SCROLL_GLIDE_MS: f32 = 110.;

/// Curva exponencial de desaceleração suave (sem bounce).
pub fn ease_out_expo(t: f32) -> f32 {
    if t >= 1.0 {
        1.0
    } else if t <= 0.0 {
        0.0
    } else {
        1.0 - 2.0_f32.powf(-10.0 * t)
    }
}

/// Helper padrão de animação com `ease_out_expo`.
pub fn anim(ms: u64) -> Animation {
    Animation::new(Duration::from_millis(ms)).with_easing(ease_out_expo)
}

/// Aceleração e freio simétricos: para o que abre perto do cursor e deve chegar com calma.
pub fn gentle(ms: u64) -> Animation {
    Animation::new(Duration::from_millis(ms)).with_easing(|t: f32| t * t * (3.0 - 2.0 * t))
}

/// Intervalo das animações contínuas (mascote): ~20 FPS em entidade isolada.
pub const CONTINUOUS_ANIM_MS: u64 = 50;

/// Animação em repetição. Cada passo redesenha a janela, então todas andam no mesmo
/// relógio, a 20 passos por segundo: várias juntas custam o mesmo que uma.
pub fn looping(duration_ms: u64) -> gpui_kit::Animation {
    gpui_kit::Animation::new(std::time::Duration::from_millis(duration_ms))
        .repeat_synced()
        .with_steps((duration_ms / CONTINUOUS_ANIM_MS) as usize)
}

/// Avalia se uma animação contínua (mascote) deve rodar.
pub fn should_animate_continuous(
    reduced_motion: bool,
    window_active: bool,
    window_visible: bool,
    modal_open: bool,
    mounted: bool,
) -> bool {
    !reduced_motion && window_active && window_visible && !modal_open && mounted
}

/// Interpreta valor textual de configuração para movimento reduzido (`FLUX_REDUCED_MOTION`).
fn parse_bool_flag(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// Interpreta `gtk-enable-animations` do `settings.ini` do GTK (Linux).
pub(crate) fn parse_gtk_animations_disabled(contents: &str) -> Option<bool> {
    for line in contents.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        if k.trim().eq_ignore_ascii_case("gtk-enable-animations")
            && let Some(enabled) = parse_bool_flag(v)
        {
            return Some(!enabled);
        }
    }
    None
}

/// Detecta preferência de movimento reduzido do sistema de forma leve (sem subprocessos).
pub fn detect_os_reduced_motion() -> bool {
    #[cfg(test)]
    {
        false
    }
    #[cfg(not(test))]
    {
        use std::sync::OnceLock;
        static CACHED: OnceLock<bool> = OnceLock::new();
        *CACHED.get_or_init(|| {
            if let Ok(raw) = std::env::var("FLUX_REDUCED_MOTION")
                && let Some(val) = parse_bool_flag(&raw)
            {
                return val;
            }
            if let Ok(raw) = std::env::var("GTK_ENABLE_ANIMATIONS")
                && let Some(enabled) = parse_bool_flag(&raw)
            {
                return !enabled;
            }
            let xdg = std::env::var_os("XDG_CONFIG_HOME")
                .filter(|v| !v.is_empty())
                .map(std::path::PathBuf::from)
                .or_else(|| {
                    std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config"))
                });
            if let Some(cfg) = xdg {
                for rel in ["gtk-4.0/settings.ini", "gtk-3.0/settings.ini"] {
                    let path = cfg.join(rel);
                    if let Ok(text) = std::fs::read_to_string(path)
                        && let Some(disabled) = parse_gtk_animations_disabled(&text)
                    {
                        return disabled;
                    }
                }
            }
            false
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_duration_follows_the_base_speed() {
        assert_eq!(DURATION_MS, BASE_MS);
        assert_eq!(POPOVER_MS, BASE_MS);
        assert_eq!(OVERLAY_MS, BASE_MS);
        assert_eq!(STAGE_MS, BASE_MS);
        assert_eq!((PANEL_MS, REVEAL_MS, CLOSE_MS), (300, 260, 150));
    }

    #[test]
    fn ease_out_expo_bounds_and_clamping() {
        assert_eq!(ease_out_expo(0.0), 0.0);
        assert_eq!(ease_out_expo(-0.5), 0.0);
        assert_eq!(ease_out_expo(1.0), 1.0);
        assert_eq!(ease_out_expo(1.5), 1.0);
    }

    #[test]
    fn ease_out_expo_is_monotonic_and_fast_out() {
        let mut prev = ease_out_expo(0.0);
        for i in 1..=20 {
            let t = i as f32 / 20.0;
            let v = ease_out_expo(t);
            assert!(v >= prev, "curva não monotônica em t={t}: {v} < {prev}");
            prev = v;
        }
        assert!(
            ease_out_expo(0.2) > 0.7,
            "esperado > 0.7 em t=0.2, obteve {}",
            ease_out_expo(0.2)
        );
    }

    #[test]
    fn continuous_animation_respects_reduced_motion_focus_visibility_and_modals() {
        assert!(should_animate_continuous(false, true, true, false, true));
        assert!(!should_animate_continuous(true, true, true, false, true));
        assert!(!should_animate_continuous(false, false, true, false, true));
        assert!(!should_animate_continuous(false, true, false, false, true));
        assert!(!should_animate_continuous(false, true, true, true, true));
        assert!(!should_animate_continuous(false, true, true, false, false));
        assert_eq!(CONTINUOUS_ANIM_MS, 50);
    }

    #[test]
    fn gtk_reduced_motion_parser_handles_comments_and_flags() {
        assert_eq!(
            parse_gtk_animations_disabled("# gtk-enable-animations=0\n"),
            None
        );
        assert_eq!(
            parse_gtk_animations_disabled("[Settings]\ngtk-enable-animations = false\n"),
            Some(true)
        );
        assert_eq!(
            parse_gtk_animations_disabled("gtk-enable-animations=1\n"),
            Some(false)
        );
        assert_eq!(parse_bool_flag("yes"), Some(true));
        assert_eq!(parse_bool_flag("off"), Some(false));
        assert_eq!(parse_bool_flag("maybe"), None);
    }
}
