use std::time::Duration;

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

/// Ponto ou indicador vivo de estado; nada quando ocioso.
pub fn state_glyph(theme: Theme, state: AgentState) -> Option<AnyElement> {
    let color = match state {
        AgentState::Idle => return None,
        AgentState::Working => {
            let pulse = dot(theme.info).with_animation(
                "state-working-pulse",
                Animation::new(Duration::from_millis(1200))
                    .repeat()
                    .with_max_fps(30.)
                    .with_easing(pulsating_between(0.3, 1.0)),
                |el, delta| el.opacity(delta),
            );
            return Some(pulse.into_any_element());
        }
        AgentState::WaitingApproval | AgentState::WaitingInput => theme.warn,
        AgentState::Done => theme.ok,
        AgentState::Error => theme.bad,
    };
    Some(dot(color).into_any_element())
}

/// Anel que gira enquanto o trabalho não termina.
pub fn spinner(id: impl Into<ElementId>, size: f32, color: u32) -> AnyElement {
    super::icon("loader", size, color)
        .with_animation(
            id,
            Animation::new(Duration::from_secs(1))
                .repeat()
                .with_max_fps(30.),
            |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
        )
        .into_any_element()
}
