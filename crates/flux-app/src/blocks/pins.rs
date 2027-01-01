//! Itens que o agente fixou na conversa para a pessoa abrir ou rodar.

use flux_protocol::tr;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    components::{ButtonKind, button, icon, icon_button},
    shell::Shell,
    state::Chat,
    theme::{MONO_FONT, Theme},
};

pub fn pins_card(
    chat: &Chat,
    thread: &str,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Option<AnyElement> {
    if chat.pins.is_empty() {
        return None;
    }
    let rows: Vec<AnyElement> = chat
        .pins
        .iter()
        .enumerate()
        .map(|(index, pin)| {
            let (symbol, action) = match pin.kind.as_str() {
                "url" => ("external-link", tr!("Abrir", "Open")),
                "file" => ("file", tr!("Abrir", "Open")),
                _ => ("terminal", tr!("Abrir no terminal", "Open in terminal")),
            };
            let (open, opened) = (thread.to_owned(), pin.clone());
            let (close, closed) = (thread.to_owned(), pin.clone());
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .py(px(2.))
                .child(icon(symbol, 12., theme.mut_))
                .when(!pin.label.is_empty(), |row| {
                    row.child(div().flex_none().child(pin.label.clone()))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px(11.))
                        .text_color(rgb(theme.mut_))
                        .child(pin.value.clone()),
                )
                .child(
                    button(("pin-open", index), theme, ButtonKind::Secondary, action)
                        .debug_selector(move || format!("pin-open-{index}"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_pin(&open, &opened, window, cx);
                        })),
                )
                .child(
                    icon_button(
                        ("pin-close", index),
                        theme,
                        "x",
                        tr!("Dispensar", "Dismiss"),
                    )
                    .debug_selector(move || format!("pin-close-{index}"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.store.update(cx, |store, cx| {
                            store.unpin(&close, &closed.kind, &closed.value);
                            cx.notify();
                        });
                    })),
                )
                .into_any_element()
        })
        .collect();
    Some(
        div()
            .id("pins-card")
            .debug_selector(|| "pins-card".into())
            .flex()
            .flex_col()
            .flex_none()
            .max_h(px(140.))
            .overflow_y_scroll()
            .mx(px(12.))
            .mb(px(6.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(crate::theme::radius::MD))
            .border_1()
            .border_color(rgb(theme.line))
            .bg(rgb(theme.raise))
            .text_size(px(12.))
            .children(rows)
            .into_any_element(),
    )
}
