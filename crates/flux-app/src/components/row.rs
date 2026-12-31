use gpui_kit::prelude::*;
use gpui_kit::*;

use super::icon;
use crate::theme::{Theme, radius, size};

/// Linha clicável de lista (sidebar, menus, bots).
pub fn row(id: impl Into<ElementId>, theme: Theme, selected: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(9.))
        .h(px(size::ROW))
        .px_2()
        .rounded(px(radius::MD))
        .cursor_pointer()
        .whitespace_nowrap()
        .overflow_hidden()
        .when(selected, |row| row.bg(rgb(theme.raise)))
        .hover(|row| row.bg(rgb(if selected { theme.raise } else { theme.hover })))
        .active(|row| row.opacity(0.8))
}

/// Ação pequena dentro de uma linha; não repassa o clique para a linha.
pub fn hover_action(id: impl Into<ElementId>, theme: Theme, name: &str) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(20.))
        .rounded(px(radius::SM))
        .cursor_pointer()
        .hover(|b| b.bg(rgb(theme.raise)))
        .active(|b| b.opacity(0.7))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(icon(name, 11., theme.mut_))
}
