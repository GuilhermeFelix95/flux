//! Interruptor desenhado; o chamador liga clique e teclado no contêiner.

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme::{Theme, lift};

pub fn switch_track(theme: Theme, on: bool) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .when(on, |t| t.justify_end())
        .w(px(32.))
        .h(px(20.))
        .p(px(2.))
        .rounded_full()
        .bg(rgb(if on { theme.fg } else { theme.focus }))
        .child(
            div()
                .size(px(16.))
                .rounded_full()
                .shadow(lift())
                .bg(rgb(if on { theme.pane } else { theme.fg })),
        )
}
