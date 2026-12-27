//! Peças visuais sem estado.

use flux_protocol::AgentState;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme::Theme;

/// Linha clicável da sidebar.
pub fn row(id: impl Into<ElementId>, theme: Theme, selected: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(9.))
        .px_2()
        .py(px(5.))
        .rounded(px(7.))
        .cursor_pointer()
        .whitespace_nowrap()
        .overflow_hidden()
        .when(selected, |row| row.bg(rgb(theme.raise)))
        .hover(|row| row.bg(rgb(if selected { theme.raise } else { theme.hover })))
}

pub fn chip(
    id: impl Into<ElementId>,
    theme: Theme,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(9.))
        .py(px(2.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(px(12.))
        .text_color(rgb(theme.mut_))
        .hover(|chip| chip.bg(rgb(theme.raise)).text_color(rgb(theme.fg)))
        .child(label.into())
}

pub fn heading(theme: Theme, label: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .px_2()
        .pb_1()
        .text_size(px(12.))
        .text_color(rgb(theme.mut_))
        .child(label)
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
        .size(px(17.))
        .rounded(px(5.))
        .bg(rgb(COLORS[sum % COLORS.len()]))
        .text_color(rgb(0x0e0f11))
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(initial)
}

pub fn state_label(theme: Theme, state: AgentState) -> Div {
    let (label, color) = match state {
        AgentState::Idle => ("Ocioso", theme.mut_),
        AgentState::Working => ("Trabalhando", theme.acc),
        AgentState::WaitingApproval => ("Aprovar", theme.warn),
        AgentState::WaitingInput => ("Responder", theme.warn),
        AgentState::Done => ("Concluído", theme.ok),
        AgentState::Error => ("Erro", theme.bad),
    };
    div()
        .flex_none()
        .ml_auto()
        .text_size(px(11.5))
        .text_color(rgb(color))
        .child(label)
}
