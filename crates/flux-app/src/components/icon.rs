use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme::{Theme, radius, size};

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
        .size(px(size::CONTROL))
        .rounded(px(radius::MD))
        .cursor_pointer()
        .hover(|button| button.bg(rgb(theme.hover)))
        .active(|button| button.opacity(0.75))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .child(icon(name, 15., color))
}
