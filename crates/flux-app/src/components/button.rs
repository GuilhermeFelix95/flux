use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme::{Theme, lift, mix, radius, size};

/// Peso visual de um botão de texto.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ButtonKind {
    /// Ação principal: preenchimento monocromático.
    Primary,
    /// Demais ações: contorno.
    Secondary,
    /// Ação destrutiva confirmada.
    Danger,
}

/// Botão de texto; o chamador liga o clique.
pub fn button(
    id: impl Into<ElementId>,
    theme: Theme,
    kind: ButtonKind,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let (bg, fg, border) = match kind {
        ButtonKind::Primary => (theme.fg, theme.pane, theme.fg),
        ButtonKind::Secondary => (theme.pane, theme.fg, theme.line),
        ButtonKind::Danger => (theme.bad, theme.pane, theme.bad),
    };
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(size::BUTTON))
        .px_3()
        .rounded(px(radius::MD))
        .border_1()
        .border_color(rgb(border))
        // Relevo: claro em cima, um tom mais fechado embaixo.
        .map(|b| match kind {
            ButtonKind::Secondary => b.bg(rgb(bg)),
            _ => b.bg(linear_gradient(
                180.,
                linear_color_stop(rgb(bg), 0.),
                linear_color_stop(rgb(mix(bg, theme.mut_, 0.28)), 1.),
            )),
        })
        .shadow(lift())
        .text_color(rgb(fg))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|b| b.opacity(0.85))
        .active(|b| b.opacity(0.7))
        .child(label.into())
}
