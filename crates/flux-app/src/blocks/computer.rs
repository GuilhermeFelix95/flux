//! Cartão no chat enquanto o agente usa (ou espera) a tela.

use flux_protocol::tr;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    components::{self, ButtonKind},
    shell::Shell,
    state::computer::ComputerState,
    theme::Theme,
};

pub(crate) fn computer_card(
    state: &ComputerState,
    thread: &str,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Option<AnyElement> {
    let control = state.control.as_ref().filter(|c| c.thread == thread);
    let text = match control {
        Some(control) if !control.summary.is_empty() => {
            format!(
                "{} · {}",
                tr!("Usando a tela", "Using the screen"),
                control.summary
            )
        }
        Some(_) => tr!("Usando a tela", "Using the screen").to_string(),
        None if state.waiting.contains(thread) => tr!(
            "Esperando a tela: outra conversa está usando",
            "Waiting for the screen: another chat is using it"
        )
        .to_string(),
        None => return None,
    };
    let image = control.and_then(|c| c.image.clone());
    Some(
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .mb(px(6.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(crate::theme::radius::MD))
            .bg(rgb(theme.pane))
            .border_1()
            .border_color(rgb(theme.line))
            .text_size(px(12.))
            .text_color(rgb(theme.fg))
            .when_some(image, |card, image| {
                card.child(
                    img(image)
                        .w(px(128.))
                        .h(px(72.))
                        .object_fit(ObjectFit::Contain),
                )
            })
            .child(div().flex_1().child(text))
            .when(control.is_some(), |card| {
                card.child(
                    components::button(
                        "computer-card-stop",
                        theme,
                        ButtonKind::Secondary,
                        tr!("Parar", "Stop"),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.stop_computer(cx))),
                )
            })
            .into_any_element(),
    )
}
