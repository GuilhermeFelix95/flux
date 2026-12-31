//! Saída animada do que já foi fechado. Quem fecha só limpa o estado; aqui o último
//! valor é guardado e desenhado esmaecendo por `CLOSE_MS`, sem tocar em cada caminho.

use std::time::{Duration, Instant};

use gpui_kit::{prelude::*, *};

use crate::motion;

pub(crate) struct Linger<T> {
    value: Option<T>,
    left: Option<Instant>,
}

impl<T> Default for Linger<T> {
    fn default() -> Self {
        Self {
            value: None,
            left: None,
        }
    }
}

impl<T: Clone> Linger<T> {
    /// O que desenhar agora e com qual opacidade (`1.0` enquanto está aberto).
    pub(crate) fn follow(&mut self, current: Option<T>, still: bool) -> Option<(T, f32)> {
        self.follow_at(current, still, Instant::now())
    }

    fn follow_at(&mut self, current: Option<T>, still: bool, now: Instant) -> Option<(T, f32)> {
        if let Some(current) = current {
            self.value = Some(current.clone());
            self.left = None;
            return Some((current, 1.));
        }
        let value = self.value.as_ref()?.clone();
        let since = now.duration_since(*self.left.get_or_insert(now));
        let total = Duration::from_millis(motion::CLOSE_MS);
        if still || since >= total {
            *self = Self::default();
            return None;
        }
        let gone = since.as_secs_f32() / total.as_secs_f32();
        Some((value, 1. - motion::ease_out_expo(gone)))
    }
}

/// Envolve o que está saindo: esmaece e não recebe mais cliques. Aberto, devolve igual.
/// Sem `id`, para não reiniciar as animações de quem está dentro.
pub(crate) fn fading(element: AnyElement, opacity: f32) -> AnyElement {
    if opacity >= 1. {
        return element;
    }
    div()
        .absolute()
        .inset_0()
        .opacity(opacity)
        .child(element)
        .child(div().absolute().inset_0().occlude())
        .into_any_element()
}

/// Surge esmaecendo quando aparece. Fica sempre em volta, aberto ou saindo.
pub(crate) fn entering(element: AnyElement, id: &'static str) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .child(element)
        .with_animation(id, motion::anim(motion::REVEAL_MS), |el, delta| {
            el.opacity(delta)
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn keeps_the_closed_value_until_the_fade_ends() {
        let mut linger = Linger::<u8>::default();
        let start = Instant::now();
        assert_eq!(linger.follow_at(None, false, start), None);
        assert_eq!(linger.follow_at(Some(7), false, start), Some((7, 1.)));
        assert_eq!(linger.follow_at(None, false, start), Some((7, 1.)));
        let (value, opacity) = linger
            .follow_at(None, false, start + Duration::from_millis(30))
            .expect("saindo");
        assert!(value == 7 && opacity < 1. && opacity > 0.);
        let end = start + Duration::from_millis(motion::CLOSE_MS);
        assert_eq!(linger.follow_at(None, false, end), None);
        // Sem movimento, some na hora.
        linger.follow_at(Some(1), false, start);
        assert_eq!(linger.follow_at(None, true, start), None);
    }
}
