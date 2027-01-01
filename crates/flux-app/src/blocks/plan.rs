//! A lista de tarefas do agente, acima do campo de mensagem enquanto ele trabalha.

use flux_protocol::tr;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{state::Chat, theme::Theme};

pub(crate) fn plan_card(chat: &Chat, theme: Theme) -> Option<AnyElement> {
    let steps = chat.running_plan()?;
    let done = steps.iter().filter(|s| s.status == "completed").count();
    let rows = steps.iter().map(|step| {
        let (mark, color) = match step.status.as_str() {
            "completed" => ("✓", theme.mut_),
            "in_progress" => ("▸", theme.acc),
            _ => ("○", theme.mut_),
        };
        let text = if step.status == "in_progress" {
            theme.fg
        } else {
            theme.mut_
        };
        div()
            .flex()
            .gap(px(8.))
            .child(
                div()
                    .w(px(12.))
                    .flex_none()
                    .text_color(rgb(color))
                    .child(mark),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(rgb(text))
                    .child(step.content.clone()),
            )
    });
    Some(
        div()
            .debug_selector(|| "plan-card".to_owned())
            .flex()
            .flex_col()
            .gap(px(4.))
            .mb(px(6.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(crate::theme::radius::MD))
            .bg(rgb(theme.pane))
            .border_1()
            .border_color(rgb(theme.line))
            .text_size(px(12.))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme.mut_))
                    .child(format!(
                        "{} · {done}/{}",
                        tr!("Tarefas", "Tasks"),
                        steps.len()
                    )),
            )
            .child(
                div()
                    .id("plan-steps")
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .max_h(px(140.))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .into_any_element(),
    )
}
