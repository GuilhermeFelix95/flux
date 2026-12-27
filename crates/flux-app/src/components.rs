//! Peças visuais sem estado.

use std::time::Duration;

use flux_protocol::AgentState;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme::Theme;

pub fn icon(name: &str, size: f32, color: u32) -> Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .flex_none()
        .size(px(size))
        .text_color(rgb(color))
}

/// Botão só com ícone; o nome da ação aparece na dica.
pub fn icon_button(
    id: impl Into<ElementId>,
    theme: Theme,
    name: &str,
    tip: &'static str,
) -> Stateful<Div> {
    icon_button_colored(id, theme, name, theme.mut_, tip)
}

/// Botão só com ícone usando cor própria para o glifo.
pub fn icon_button_colored(
    id: impl Into<ElementId>,
    theme: Theme,
    name: &str,
    color: u32,
    tip: &'static str,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(26.))
        .rounded(px(7.))
        .cursor_pointer()
        .hover(|button| button.bg(rgb(theme.hover)))
        .active(|button| button.opacity(0.75))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .child(icon(name, 15., color))
}

/// Linha clicável da sidebar.
pub fn row(id: impl Into<ElementId>, theme: Theme, selected: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(9.))
        .h(px(30.))
        .px_2()
        .rounded(px(7.))
        .cursor_pointer()
        .whitespace_nowrap()
        .overflow_hidden()
        .when(selected, |row| row.bg(rgb(theme.raise)))
        .hover(|row| row.bg(rgb(if selected { theme.raise } else { theme.hover })))
        .active(|row| row.opacity(0.8))
}

/// Quadrado com a inicial, com cor estável pelo nome.
pub fn square(name: &str) -> Div {
    const COLORS: [u32; 5] = [0x4fc1ad, 0xe39163, 0x7ea2e8, 0xa58be8, 0xd7b45a];
    let sum: usize = name.bytes().map(usize::from).sum();
    let initial: String = name.chars().take(1).flat_map(char::to_uppercase).collect();
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(18.))
        .rounded(px(5.))
        .bg(rgb(COLORS[sum % COLORS.len()]))
        .text_color(rgb(0x000000))
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(initial)
}

/// Ponto ou indicador vivo de estado; nada quando ocioso.
pub fn state_glyph(theme: Theme, state: AgentState) -> Option<AnyElement> {
    let color = match state {
        AgentState::Idle => return None,
        AgentState::Working => {
            let pulse = div()
                .flex_none()
                .size(px(7.))
                .rounded_full()
                .bg(rgb(theme.acc))
                .with_animation(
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
    let dot = div().flex_none().size(px(7.)).rounded_full().bg(rgb(color));
    Some(dot.into_any_element())
}
