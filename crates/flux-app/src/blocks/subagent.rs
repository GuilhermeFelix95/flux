//! Atividade dos subagentes na conversa e no card de orquestração.

use crate::components::spinner;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flux_protocol::{SubagentInfo, SubagentStatus, tr, trf};
use gpui_kit::{
    Animation, AnimationExt, AnyElement, BoxShadow, Context, Div, FontWeight, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, Transformation,
    component::tooltip::Tooltip, div, img, linear_color_stop, linear_gradient, percentage, point,
    prelude::FluentBuilder, pulsating_between, px, relative, rgb, rgba,
};

use crate::{
    blocks::chat::provider_icon,
    components::icon,
    motion,
    shell::Shell,
    state::format_compact_tokens,
    theme::{MONO_FONT, Theme},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Working,
    Success,
    Failure,
}

pub fn phase(list: &[SubagentInfo]) -> Phase {
    if list.iter().any(|s| s.status == SubagentStatus::Working) {
        Phase::Working
    } else if list.iter().all(|s| s.status == SubagentStatus::Completed) {
        Phase::Success
    } else {
        Phase::Failure
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn duration(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {}s", secs / 60, secs % 60)
    }
}

fn elapsed(list: &[SubagentInfo]) -> String {
    let start = list.iter().map(|s| s.started_at).min().unwrap_or_default();
    let end = list
        .iter()
        .map(|s| s.finished_at.unwrap_or_else(now))
        .max()
        .unwrap_or(start);
    duration(end - start)
}

fn done_count(list: &[SubagentInfo]) -> usize {
    list.iter()
        .filter(|s| s.status == SubagentStatus::Completed)
        .count()
}

pub fn format_context(used: Option<u64>, size: Option<u64>) -> Option<String> {
    let size = size.filter(|&s| s > 0)?;
    let used = used.unwrap_or(0);
    Some(format!(
        "{}/{}",
        format_compact_tokens(used),
        format_compact_tokens(size)
    ))
}

pub fn subtitle(list: &[SubagentInfo]) -> String {
    match phase(list) {
        Phase::Working => trf!(
            "{} de {} concluído",
            "{} of {} completed",
            done_count(list),
            list.len()
        ),
        Phase::Success => trf!("Concluído · {}", "Completed · {}", elapsed(list)),
        Phase::Failure => {
            let failed = list.len() - done_count(list);
            let noun = if failed == 1 {
                tr!("falha", "failure")
            } else {
                tr!("falhas", "failures")
            };
            trf!(
                "{failed} {noun} · feche quando quiser",
                "{failed} {noun} · close when you like"
            )
        }
    }
}

/// Ação ao vivo, resultado ou erro, sempre em uma linha.
fn status_line(info: &SubagentInfo) -> String {
    let (text, fallback) = match info.status {
        SubagentStatus::Working => (&info.last_action, tr!("Executando…", "Running…")),
        SubagentStatus::Failed => (&info.error, tr!("Falha na execução", "Run failed")),
        SubagentStatus::Cancelled => (&None, tr!("Cancelado", "Cancelled")),
        SubagentStatus::Completed => (&info.summary, tr!("Concluído", "Completed")),
    };
    text.as_deref()
        .unwrap_or_default()
        .lines()
        // O resumo vem em markdown; a linha mostra só o texto.
        .map(|l| l.replace("**", "").replace('`', "").trim().to_owned())
        .find(|l| !l.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

fn agent_tooltip(info: &SubagentInfo) -> String {
    let head = match info.model.as_deref().filter(|m| !m.is_empty()) {
        Some(model) => format!("{}/{model}", info.provider),
        None => info.provider.clone(),
    };
    let mut parts = vec![head];
    if let Some(effort) = info.effort.as_deref().filter(|e| !e.is_empty()) {
        parts.push(effort.to_owned());
    }
    if info.isolation == "worktree" {
        match info.worktree_path.as_deref().filter(|p| !p.is_empty()) {
            Some(path) => parts.push(format!("worktree: {path}")),
            None => parts.push("worktree".to_owned()),
        }
    }
    parts.join(" · ")
}

/// Moldura hairline 28 px com o mascote oficial do Flux.
fn mascot_frame(theme: Theme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(28.))
        .rounded(px(crate::theme::radius::LG))
        .bg(rgb(theme.raise))
        .border_1()
        .border_color(rgb(theme.line))
        .child(
            img("brand/flux-icon.png")
                .flex_none()
                .size(px(24.))
                .rounded(px(crate::theme::radius::MD)),
        )
}

fn glow() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: rgba(crate::theme::fixed::SCRIM).into(),
        offset: point(px(0.), px(18.)),
        blur_radius: px(44.),
        spread_radius: px(0.),
        inset: false,
    }]
}

fn beam_glow(color: u32) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: rgba((color << 8) | 0xb3).into(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(6.),
        spread_radius: px(0.),
        inset: false,
    }]
}

/// Trilha vertical ("cabo de energia") alinhada ao centro dos anéis de 28 px.
fn energy_connector(id: SharedString, status: SubagentStatus, theme: Theme) -> AnyElement {
    let track_bg = match status {
        SubagentStatus::Working => rgba((theme.info << 8) | 0x2e),
        SubagentStatus::Completed => rgba((theme.ok << 8) | 0x66),
        SubagentStatus::Failed | SubagentStatus::Cancelled => rgba((theme.bad << 8) | 0x66),
    };
    let track = div()
        .relative()
        .w(px(2.))
        .h(px(18.))
        .rounded_full()
        .overflow_hidden()
        .bg(track_bg)
        .when(status == SubagentStatus::Working, |t| {
            let beam = div()
                .absolute()
                .left_0()
                .w(px(2.))
                .h(px(10.))
                .rounded_full()
                .flex()
                .flex_col()
                .shadow(beam_glow(theme.info))
                .child(div().w_full().h(px(5.)).bg(linear_gradient(
                    180.,
                    linear_color_stop(rgba(theme.info << 8), 0.),
                    linear_color_stop(rgb(theme.info), 1.),
                )))
                .child(div().w_full().h(px(5.)).bg(linear_gradient(
                    180.,
                    linear_color_stop(rgb(0xffffff), 0.),
                    linear_color_stop(rgba(theme.info << 8), 1.),
                )))
                .with_animation(
                    id,
                    Animation::new(Duration::from_millis(1000))
                        .repeat()
                        .with_max_fps(60.),
                    |el, delta| el.top(px(-8. + 26. * delta)),
                );
            t.child(beam)
        });

    div()
        .pl(px(8.))
        .flex()
        .child(div().w(px(28.)).flex().justify_center().child(track))
        .into_any_element()
}

fn small_button(id: SharedString, name: &str, theme: Theme) -> gpui_kit::Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(24.))
        .rounded(px(crate::theme::radius::MD))
        .cursor_pointer()
        .hover(|b| b.bg(rgb(theme.raise)))
        .child(icon(name, 13., theme.mut_))
}

/// Independente da barra lateral: dispensar o painel não apaga o histórico do chat.
pub(super) fn activity_strip(
    thread: &flux_protocol::Thread,
    chat: &crate::state::Chat,
    tasks: &[SubagentInfo],
    expanded: bool,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Option<AnyElement> {
    use SubagentStatus::*;
    let native = &chat.native_agents;
    let total = tasks.len() + native.len();
    if total == 0 {
        return None;
    }
    let statuses = tasks
        .iter()
        .map(|s| s.status)
        .chain(native.iter().filter_map(|s| s.status));
    let running = statuses.clone().filter(|s| *s == Working).count();
    let failures = statuses.filter(|s| *s == Failed).count();
    let tone = if running > 0 {
        theme.info
    } else if failures > 0 {
        theme.bad
    } else {
        theme.mut_
    };
    let tid = thread.id.clone();
    let focus = tasks.iter().rev().find(|s| s.status == Working);
    let preview = focus
        .map(|s| {
            let model = s.model.as_deref().unwrap_or(&s.provider);
            format!("{model} · {}", s.title)
        })
        .or_else(|| {
            native
                .iter()
                .rev()
                .find(|s| s.status == Some(Working))
                .map(|s| s.model.clone().unwrap_or_else(|| s.title.clone()))
        })
        .unwrap_or_else(|| tr!("Ver histórico", "View history").to_owned());
    let mut label = if total == 1 {
        tr!("1 subagente", "1 subagent").to_string()
    } else {
        trf!("{total} subagentes", "{total} subagents")
    };
    if running > 0 {
        label.push_str(&trf!(" · {running} em execução", " · {running} running"));
    }
    if failures > 0 {
        label.push_str(&trf!(" · {failures} com erro", " · {failures} failed"));
    }
    let header =
        div()
            .id(SharedString::from(format!("agent-toggle-{tid}")))
            .debug_selector(|| "agent-toggle".into())
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(32.))
            .rounded(px(crate::theme::radius::MD))
            .hover(|r| r.bg(rgb(theme.hover)))
            .cursor_pointer()
            .child(if running > 0 && !cx.reduce_motion() {
                spinner(
                    SharedString::from(format!("agent-progress-{tid}")),
                    14.,
                    tone,
                )
            } else {
                icon("agent", 14., tone).into_any_element()
            })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(tone))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(theme.mut_))
                    .when(!expanded, |r| r.child(preview)),
            )
            .child(icon("chevron-right", 12., theme.mut_).with_transformation(
                Transformation::rotate(percentage(if expanded { 0.25 } else { 0.75 })),
            ))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.expanded_agent_lists.remove(&tid) {
                    this.expanded_agent_lists.insert(tid.clone());
                }
                cx.notify();
            }));
    let mut strip = div()
        .flex_none()
        .mb_1()
        .text_size(px(12.))
        .text_color(rgb(theme.fg))
        .rounded(px(crate::theme::radius::MD))
        .bg(rgb(theme.pane));
    if expanded {
        let mut rows = div()
            .id(SharedString::from(format!("agent-list-{}", thread.id)))
            .max_h(px(168.))
            .overflow_y_scroll()
            .px_1()
            .pb_1();
        for working in [true, false] {
            for task in tasks
                .iter()
                .rev()
                .filter(|t| (t.status == Working) == working)
            {
                rows = rows.child(agent_row(task, theme, cx));
            }
            for entry in native
                .iter()
                .rev()
                .filter(|t| (t.status == Some(Working)) == working)
            {
                // O provedor pode informar só a chamada, sem uma conversa navegável.
                let (status, color) = match entry.status {
                    Some(Working) => (tr!("Em execução", "Running"), theme.info),
                    Some(Completed) => (tr!("Chamada concluída", "Call completed"), theme.ok),
                    Some(Failed) => (tr!("Falha na chamada", "Call failed"), theme.bad),
                    Some(Cancelled) => (tr!("Cancelada", "Cancelled"), theme.mut_),
                    None => (tr!("Sem confirmação", "Unconfirmed"), theme.mut_),
                };
                rows = rows.child(
                    div()
                        .debug_selector(|| "native-agent-entry".into())
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_2()
                        .child(icon(provider_icon(&thread.provider_id), 14., theme.mut_))
                        .child(div().flex_1().min_w_0().truncate().child(format!(
                            "{} · {}",
                            entry.title,
                            entry.model.as_deref().unwrap_or(&thread.provider_id)
                        )))
                        .child(div().flex_none().text_color(rgb(color)).child(status)),
                );
            }
        }
        strip = strip.child(rows);
    }
    Some(strip.child(header).into_any_element())
}

fn agent_row(info: &SubagentInfo, theme: Theme, cx: &mut Context<Shell>) -> AnyElement {
    let working = info.status == SubagentStatus::Working;
    let animate = working && !cx.reduce_motion();
    let color = match info.status {
        SubagentStatus::Working => theme.info,
        SubagentStatus::Completed => theme.ok,
        SubagentStatus::Failed => theme.bad,
        SubagentStatus::Cancelled => theme.mut_,
    };
    let title = if info.role.is_empty() || info.role == "Subagente" || info.role == info.title {
        info.title.clone()
    } else {
        format!("{} · {}", info.role, info.title)
    };
    let tip = trf!(
        "Abrir conversa · {}\n{}",
        "Open chat · {}\n{}",
        info.title,
        agent_tooltip(info)
    );
    let id = info.task_id.clone();
    let group = SharedString::from(format!("agent-row-{id}"));
    let cancel_id = id.clone();
    let child_id = info.child_thread_id.clone();

    let ring = div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(28.))
        .rounded_full()
        .bg(rgb(theme.raise))
        .when(!working, |r| {
            r.border_2().border_color(rgba((color << 8) | 0x80))
        })
        .child(icon(provider_icon(&info.provider), 13., theme.fg))
        .when(animate, |r| {
            r.child(div().absolute().top_0().left_0().child(spinner(
                SharedString::from(format!("spin-{id}")),
                28.,
                color,
            )))
        });

    let line = div()
        .truncate()
        .text_size(px(11.5))
        .text_color(rgb(if info.status == SubagentStatus::Failed {
            theme.bad
        } else {
            theme.mut_
        }))
        .child(status_line(info));
    let line = if animate {
        line.with_animation(
            SharedString::from(format!("live-{id}")),
            Animation::new(Duration::from_millis(1600))
                .repeat()
                .with_max_fps(30.)
                .with_easing(pulsating_between(0.45, 1.0)),
            |el, delta| el.opacity(delta),
        )
        .into_any_element()
    } else {
        line.into_any_element()
    };

    let time = duration(info.finished_at.unwrap_or_else(now) - info.started_at);
    let ctx = format_context(info.context_used, info.context_size);
    let mark = match info.status {
        SubagentStatus::Completed => Some("check"),
        SubagentStatus::Failed | SubagentStatus::Cancelled => Some("x"),
        SubagentStatus::Working => None,
    };

    div()
        .id(SharedString::from(format!("agent-row-el-{id}")))
        .debug_selector(move || format!("agent-entry-{id}"))
        .group(group.clone())
        .flex()
        .items_center()
        .gap(px(11.))
        .px(px(8.))
        .py(px(7.))
        .rounded(px(crate::theme::radius::LG))
        .hover(|r| r.bg(rgba(0xffffff0a)))
        .cursor_pointer()
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_linked_thread(&child_id, false, window, cx);
        }))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .child(ring)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!(
                            "{} · {}",
                            title,
                            info.model.as_deref().unwrap_or(&info.provider)
                        )),
                )
                .child(line),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .items_end()
                .gap(px(2.))
                .text_size(px(11.))
                .text_color(rgb(theme.mut_))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .children(mark.map(|name| icon(name, 12., color)))
                        .when_some(ctx, |r, ctx_label| {
                            r.child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.))
                                    .text_color(rgb(theme.mut_))
                                    .child(format!("{ctx_label} ·")),
                            )
                        })
                        .child(time),
                )
                .when(working, |right| {
                    right.child(
                        div()
                            .id(SharedString::from(format!("cancel-{cancel_id}")))
                            .invisible()
                            .group_hover(group, |b| b.visible())
                            .cursor_pointer()
                            .text_color(rgb(theme.bad))
                            .child(tr!("Cancelar", "Cancel"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.store
                                    .update(cx, |s, cx| s.cancel_subagent(&cancel_id, cx));
                            })),
                    )
                }),
        )
        .into_any_element()
}

pub struct CardState<'a> {
    pub thread_id: &'a str,
    pub profile: Option<&'a str>,
    pub planner_context: Option<(u64, u64)>,
    pub minimized: bool,
    pub closing: bool,
}

const CARD_COL_WIDTH: f32 = 332.0;

/// `None` quando a conversa não tem subagentes visíveis.
pub fn floating_card(
    list: &[SubagentInfo],
    state: CardState,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Option<AnyElement> {
    if list.is_empty() {
        return None;
    }
    let tid = state.thread_id.to_owned();
    let phase = phase(list);

    if state.minimized {
        let label = trf!(
            "{} de {} · {}",
            "{} of {} · {}",
            done_count(list),
            list.len(),
            elapsed(list)
        );
        let pill = div()
            .id(SharedString::from(format!("orch-pill-{tid}")))
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(8.))
            .pr(px(13.))
            .py(px(6.))
            .rounded_full()
            .bg(rgb(theme.raise))
            .border_1()
            .border_color(rgb(theme.focus))
            .shadow(glow())
            .cursor_pointer()
            .text_size(px(12.))
            .child(if phase == Phase::Working {
                spinner(
                    SharedString::from(format!("pill-spin-{tid}")),
                    14.,
                    theme.info,
                )
            } else {
                img("brand/flux-icon.png")
                    .flex_none()
                    .size(px(16.))
                    .rounded(px(crate::theme::radius::SM))
                    .into_any_element()
            })
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.orch_minimized.remove(&tid);
                cx.notify();
            }));
        return Some(pill.into_any_element());
    }

    let (from, to) = match phase {
        Phase::Working => (theme.info, theme.skill),
        Phase::Success => (theme.ok, theme.ok),
        Phase::Failure => (theme.bad, theme.bad),
    };
    let finished = list
        .iter()
        .filter(|s| s.status != SubagentStatus::Working)
        .count();
    // Um mínimo visível mostra que o trabalho começou.
    let progress = (finished as f32 / list.len() as f32).max(0.06);
    let close_tid = tid.clone();
    let min_tid = tid.clone();

    let header = div()
        .flex()
        .items_center()
        .gap(px(11.))
        .pl(px(14.))
        .pr(px(10.))
        .pt(px(12.))
        .pb(px(10.))
        .child(mascot_frame(theme))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .min_w_0()
                        .gap(px(5.))
                        .text_size(px(13.))
                        .child(
                            div()
                                .flex_none()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(tr!("Orquestração", "Orchestration")),
                        )
                        .when_some(state.profile, |row, name| {
                            row.child(div().flex_none().text_color(rgb(theme.mut_)).child("·"))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(theme.mut_))
                                        .child(name.to_owned()),
                                )
                        }),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.))
                        .text_color(rgb(theme.mut_))
                        .child(
                            match state
                                .planner_context
                                .and_then(|(u, s)| format_context(Some(u), Some(s)))
                            {
                                Some(ctx) => {
                                    trf!(
                                        "{} · Planejador {ctx}",
                                        "{} · Planner {ctx}",
                                        subtitle(list)
                                    )
                                }
                                None => subtitle(list),
                            },
                        ),
                ),
        )
        .child(
            small_button(
                SharedString::from(format!("orch-min-{tid}")),
                "minus",
                theme,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.orch_minimized.insert(min_tid.clone());
                cx.notify();
            })),
        )
        .when(phase == Phase::Failure, |head| {
            head.child(
                small_button(SharedString::from(format!("orch-close-{tid}")), "x", theme).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.close_orchestration(&close_tid, cx);
                    }),
                ),
            )
        });

    let mut rows: Vec<AnyElement> = Vec::with_capacity(list.len() * 2);
    for info in list {
        rows.push(energy_connector(
            SharedString::from(format!("orch-cable-{}", info.task_id)),
            info.status,
            theme,
        ));
        rows.push(agent_row(info, theme, cx));
    }

    let body = div()
        .flex()
        .flex_col()
        .rounded(px(crate::theme::radius::XL))
        .overflow_hidden()
        .bg(rgb(theme.pane))
        .child(header)
        .child(div().h(px(2.)).w_full().bg(rgb(theme.line)).child(
            div().h_full().w(relative(progress)).bg(linear_gradient(
                90.,
                linear_color_stop(rgb(from), 0.),
                linear_color_stop(rgb(to), 1.),
            )),
        ))
        .child(
            div()
                .id(SharedString::from(format!("orch-rows-{tid}")))
                .flex()
                .flex_col()
                .max_h(px(320.))
                .overflow_y_scroll()
                .px(px(6.))
                .pb(px(6.))
                .children(rows),
        );

    // Borda em degradê: 1 px do fundo externo aparece em volta do corpo.
    let card = div()
        .w(px(CARD_COL_WIDTH))
        .p(px(1.))
        .rounded(px(crate::theme::radius::XL))
        .bg(linear_gradient(
            160.,
            linear_color_stop(rgb(theme.focus), 0.),
            linear_color_stop(rgb(theme.line), 0.6),
        ))
        .shadow(glow())
        .child(body);

    let closing = state.closing;
    let anim = SharedString::from(format!("orch-card-{tid}-{closing}"));
    Some(
        div()
            .flex_none()
            .overflow_hidden()
            .child(card)
            .with_animation(anim, motion::anim(motion::DURATION_MS), move |el, delta| {
                let shown = if closing { 1.0 - delta } else { delta };
                el.w(px(CARD_COL_WIDTH * shown)).opacity(shown)
            })
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use flux_protocol::{SubagentInfo, SubagentStatus};

    use super::{Phase, agent_tooltip, format_context, phase, status_line, subtitle};

    pub(crate) fn task(id: &str, status: &str) -> SubagentInfo {
        serde_json::from_value(serde_json::json!({
            "task_id": id, "parent_thread_id": "t", "child_thread_id": id,
            "title": "Tarefa", "role": "Revisor", "provider": "claude",
            "isolation": "shared", "status": status,
            "started_at": 100, "finished_at": 133,
        }))
        .expect("subagente válido")
    }

    #[core::prelude::v1::test]
    fn card_phase_and_subtitle_follow_the_tasks() {
        let running = [task("a", "completed"), task("b", "working")];
        assert_eq!(phase(&running), Phase::Working);
        assert_eq!(subtitle(&running), "1 de 2 concluído");
        let ok = [task("a", "completed")];
        assert_eq!(phase(&ok), Phase::Success);
        assert_eq!(subtitle(&ok), "Concluído · 33s");
        let failed = [task("a", "completed"), task("b", "failed")];
        assert_eq!(phase(&failed), Phase::Failure);
        assert_eq!(subtitle(&failed), "1 falha · feche quando quiser");
    }

    #[core::prelude::v1::test]
    fn markdown_summary_becomes_a_plain_line() {
        let mut info = task("a", "completed");
        info.summary = Some("\n**Parecer: `ok`**\nresto".into());
        assert_eq!(info.status, SubagentStatus::Completed);
        assert_eq!(status_line(&info), "Parecer: ok");
    }

    #[core::prelude::v1::test]
    fn tooltip_includes_provider_model_effort_and_worktree() {
        let mut info = task("a", "working");
        info.provider = "antigravity".into();
        info.model = Some("gemini-helium".into());
        info.effort = Some("medium".into());
        assert_eq!(agent_tooltip(&info), "antigravity/gemini-helium · medium");

        info.isolation = "worktree".into();
        info.worktree_path = Some("/tmp/wt-1".into());
        assert_eq!(
            agent_tooltip(&info),
            "antigravity/gemini-helium · medium · worktree: /tmp/wt-1"
        );
    }

    #[core::prelude::v1::test]
    fn context_formatter_uses_compact_tokens_only_when_size_is_known() {
        assert_eq!(format_context(None, None), None);
        assert_eq!(format_context(Some(12_000), Some(0)), None);
        assert_eq!(
            format_context(Some(18_200), Some(1_000_000)),
            Some("18.2k/1M".into())
        );
    }
}
