//! Curvas e durações centralizadas de animação (100% GPUI nativo, 0% CPU em idle).

use std::time::Duration;

use gpui_kit::Animation;

/// Popovers rápidos e suaves: `@`, modelo, escudo, menu `+`, uso/quotas.
pub const POPOVER_MS: u64 = 300;
/// Overlays e cards de destaque: Command Palette, Perguntas, Subagentes, Review, Toasts, Settings.
pub const OVERLAY_MS: u64 = 360;
/// Transições de palco: mensagem do usuário subindo pro chat, sidebar expandir/recolher.
pub const STAGE_MS: u64 = 420;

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
