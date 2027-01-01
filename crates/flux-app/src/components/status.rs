use std::time::{Duration, Instant};

use flux_protocol::AgentState;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme::{Theme, size};

/// Ponto colorido de estado.
pub fn dot(color: u32) -> Div {
    div()
        .flex_none()
        .size(px(size::DOT))
        .rounded_full()
        .bg(rgb(color))
}

/// Duração da piscada que marca o fim de uma rodada.
pub const FINISH_BLINK_MS: u64 = 900;

/// Indicador de estado: anel girando enquanto o agente trabalha, uma piscada ao
/// terminar e depois nada. Pendência e erro ficam visíveis até serem resolvidos.
pub fn state_glyph(
    theme: Theme,
    id: &str,
    state: AgentState,
    finished: Option<Instant>,
) -> Option<AnyElement> {
    let color = match state {
        AgentState::Idle => return None,
        AgentState::Done => {
            let blinking =
                finished.is_some_and(|at| at.elapsed() < Duration::from_millis(FINISH_BLINK_MS));
            return blinking.then(|| {
                dot(theme.ok)
                    .with_animation(
                        SharedString::from(format!("state-finished-{id}")),
                        Animation::new(Duration::from_millis(FINISH_BLINK_MS)),
                        |el, delta| el.opacity(blink_opacity(delta)),
                    )
                    .into_any_element()
            });
        }
        AgentState::Working => {
            return Some(spinner(
                SharedString::from(format!("state-working-{id}")),
                11.,
                theme.info,
            ));
        }
        AgentState::WaitingApproval | AgentState::WaitingInput => theme.warn,
        AgentState::Error => theme.bad,
    };
    Some(dot(color).into_any_element())
}

/// Some, reaparece uma vez e se apaga.
fn blink_opacity(delta: f32) -> f32 {
    if delta < 0.3 {
        1. - 0.8 * (delta / 0.3)
    } else if delta < 0.55 {
        0.2 + 0.8 * ((delta - 0.3) / 0.25)
    } else {
        (1. - delta) / 0.45
    }
}

/// Anel que gira enquanto o trabalho não termina.
pub fn spinner(id: impl Into<ElementId>, size: f32, color: u32) -> AnyElement {
    super::icon("loader", size, color)
        .with_animation(id, crate::motion::looping(1000), |svg, delta| {
            svg.with_transformation(Transformation::rotate(percentage(delta)))
        })
        .into_any_element()
}
