use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme::Theme;

/// Rótulo discreto de uma seção de lista.
pub fn section_label(theme: Theme, text: impl Into<SharedString>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_size(px(11.5))
        .text_color(rgb(theme.mut_))
        .child(text.into())
}
