//! Superfícies: véu, janela modal e cartão.

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme::{Theme, fixed, lift, radius};

/// Véu que cobre a janela e centraliza o conteúdo.
pub fn backdrop(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .occlude()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(fixed::SCRIM))
}

/// Corpo de uma janela modal; clicar nele não fecha o véu.
pub fn dialog(id: impl Into<ElementId>, theme: Theme, width: f32) -> Stateful<Div> {
    div()
        .id(id)
        .occlude()
        .flex()
        .flex_col()
        .gap_4()
        .w(px(width))
        .p_5()
        .rounded(px(radius::XL))
        .bg(rgb(theme.pane))
        .border_1()
        .border_color(rgb(theme.line))
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// Bloco agrupado dentro de uma página ou conversa.
pub fn card(theme: Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded(px(radius::LG))
        .border_1()
        .border_color(rgb(theme.line))
}

/// Cartão elevado sobre uma bandeja; `head` fica na bandeja, acima do cartão.
/// Desenho adaptado do affectUI (MIT).
pub fn tray(theme: Theme, head: impl IntoElement, body: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .w_full()
        .p_1()
        .rounded(px(radius::XL))
        .bg(rgb(theme.raise))
        .child(div().px_3().py_2().child(head))
        .child(
            div()
                .rounded(px(radius::XL - 4.))
                .bg(rgb(theme.pane))
                .border_1()
                .border_color(rgb(theme.line))
                .shadow(lift())
                .overflow_hidden()
                .child(body),
        )
}
