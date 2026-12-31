use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme::{Theme, radius};

fn initial(name: &str) -> String {
    name.split_whitespace()
        .filter_map(|word| word.chars().next())
        .take(1)
        .flat_map(char::to_uppercase)
        .collect()
}

/// Quadrado neutro com a inicial.
pub fn square(theme: Theme, name: &str) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(18.))
        .rounded(px(radius::SM))
        .bg(rgb(theme.raise))
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(initial(name))
}
