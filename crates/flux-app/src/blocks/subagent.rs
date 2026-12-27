//! Cards compactos de subagentes isolados exibidos na timeline da conversa.

use std::{
    collections::HashSet,
    time::{SystemTime, UNIX_EPOCH},
};

use flux_protocol::{SubagentInfo, SubagentStatus};
use gpui_kit::{
    AnimationElement, AnimationExt, Context, Div, FontWeight, InteractiveElement, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
    rgb, svg,
};

use crate::{
    blocks::chat::provider_icon,
    motion,
    shell::Shell,
    theme::{MONO_FONT, Theme},
};

fn format_duration(started_at: i64, finished_at: Option<i64>) -> String {
    let end = finished_at.unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64
    });
    let secs = (end - started_at).max(0);
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {}s", secs / 60, secs % 60)
    }
}

fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default()
        .to_owned()
}

pub fn subagents_list(
    subagents: &[SubagentInfo],
    expanded: &HashSet<String>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Option<Div> {
    if subagents.is_empty() {
        return None;
    }
    let cards = subagents.iter().map(|info| {
        let is_expanded = expanded.contains(&info.task_id);
        subagent_card(info, is_expanded, theme, cx)
    });
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .mb_2()
            .children(cards),
    )
}

fn subagent_card(
    info: &SubagentInfo,
    expanded: bool,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnimationElement<Stateful<Div>> {
    let (status_label, status_color) = match info.status {
        SubagentStatus::Working => ("Trabalhando", theme.acc),
        SubagentStatus::Completed => ("Concluído", theme.ok),
        SubagentStatus::Failed => ("Erro", theme.bad),
        SubagentStatus::Cancelled => ("Cancelado", theme.mut_),
    };

    let model_pill = match (&info.model, &info.effort) {
        (Some(m), Some(e)) => format!("{}/{m} · {e}", info.provider),
        (Some(m), None) => format!("{}/{m}", info.provider),
        (None, Some(e)) => format!("{} · {e}", info.provider),
        (None, None) => info.provider.clone(),
    };

    let duration = format_duration(info.started_at, info.finished_at);
    let preview = match info.status {
        SubagentStatus::Working => info
            .last_action
            .as_deref()
            .map(first_line)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Executando…".into()),
        SubagentStatus::Failed => info
            .error
            .as_deref()
            .map(first_line)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Falha na execução".into()),
        SubagentStatus::Cancelled => "Execução cancelada".into(),
        SubagentStatus::Completed => info
            .summary
            .as_deref()
            .map(first_line)
            .filter(|s| !s.is_empty())
            .or_else(|| info.last_action.as_deref().map(first_line))
            .unwrap_or_else(|| "Concluído".into()),
    };

    let full_detail = match info.status {
        SubagentStatus::Failed => info.error.as_deref(),
        _ => info.summary.as_deref().filter(|s| !s.trim().is_empty()),
    };
    let toggle_id = info.task_id.clone();
    let cancel_id = info.task_id.clone();
    let is_working = info.status == SubagentStatus::Working;

    div()
        .id(SharedString::from(format!("subagent-card-{}", info.task_id)))
        .flex()
        .flex_col()
        .w_full()
        .rounded(px(9.))
        .bg(rgb(theme.pane))
        .border_1()
        .border_color(rgb(theme.line))
        .overflow_hidden()
        .child(
            div()
                .id(SharedString::from(format!("subagent-head-{}", info.task_id)))
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py(px(7.))
                .cursor_pointer()
                .hover(|h| h.bg(rgb(theme.hover)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_subagent_expanded(&toggle_id, cx);
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .flex_1()
                        .min_w_0()
                        .child(
                            svg()
                                .path(provider_icon(&info.provider))
                                .size(px(14.))
                                .text_color(rgb(theme.fg))
                                .flex_none(),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme.fg))
                                .truncate()
                                .child(if !info.role.is_empty() && info.role != "Subagente" {
                                    format!("{} · {}", info.role, info.title)
                                } else {
                                    info.title.clone()
                                }),
                        )
                        .child(
                            div()
                                .flex_none()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(5.))
                                .bg(rgb(theme.raise))
                                .font_family(MONO_FONT)
                                .text_size(px(10.5))
                                .text_color(rgb(theme.mut_))
                                .child(model_pill),
                        )
                        .when(info.isolation == "worktree", |row| {
                            row.child(
                                div()
                                    .flex_none()
                                    .px(px(5.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(rgb(theme.raise))
                                    .border_1()
                                    .border_color(rgb(theme.line))
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.))
                                    .text_color(rgb(theme.warn))
                                    .child("worktree"),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .flex_none()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(status_color))
                                .child(
                                    div()
                                        .size(px(6.))
                                        .rounded_full()
                                        .bg(rgb(status_color)),
                                )
                                .child(status_label),
                        )
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(10.5))
                                .text_color(rgb(theme.mut_))
                                .child(duration),
                        )
                        .when(is_working, |right| {
                            right.child(
                                div()
                                    .id(SharedString::from(format!(
                                        "subagent-cancel-{}",
                                        info.task_id
                                    )))
                                    .px(px(7.))
                                    .py(px(2.))
                                    .rounded(px(5.))
                                    .bg(rgb(theme.raise))
                                    .border_1()
                                    .border_color(rgb(theme.line))
                                    .text_size(px(10.5))
                                    .text_color(rgb(theme.bad))
                                    .cursor_pointer()
                                    .hover(|h| h.bg(rgb(theme.hover)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.store
                                            .update(cx, |s, cx| s.cancel_subagent(&cancel_id, cx));
                                    }))
                                    .child("Cancelar"),
                            )
                        }),
                ),
        )
        .child(
            div()
                .px_3()
                .py(px(5.))
                .border_t_1()
                .border_color(rgb(theme.line))
                .text_size(px(11.5))
                .text_color(rgb(theme.mut_))
                .truncate()
                .child(preview),
        )
        .when(expanded, |card| {
            if let Some(detail) = full_detail {
                card.child(
                    div()
                        .px_3()
                        .py(px(8.))
                        .border_t_1()
                        .border_color(rgb(theme.line))
                        .bg(rgb(theme.bg))
                        .font_family(MONO_FONT)
                        .text_size(px(11.5))
                        .text_color(rgb(theme.fg))
                        .child(detail.to_owned()),
                )
            } else {
                card
            }
        })
        .with_animation(
            SharedString::from(format!("sub-card-{}", info.task_id)),
            motion::anim(motion::OVERLAY_MS),
            |el, delta| el.mt(px(10.0 * (1.0 - delta))).opacity(delta),
        )
}
