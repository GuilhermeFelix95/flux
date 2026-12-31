//! Subagentes da conversa: card flutuante acima do campo de mensagem e a janela de detalhes.

use crate::components::spinner;
use std::time::{SystemTime, UNIX_EPOCH};

use flux_protocol::{SubagentInfo, SubagentStatus, tr, trf};
use gpui_kit::{
    AnyElement, BoxShadow, Context, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, component::tooltip::Tooltip,
    div, point, prelude::FluentBuilder, px, relative, rgb, rgba,
};

use crate::{
    blocks::chat::provider_icon,
    components::icon,
    shell::Shell,
    state::format_compact_tokens,
    theme::{MONO_FONT, Theme},
};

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

pub fn format_context(used: Option<u64>, size: Option<u64>) -> Option<String> {
    let size = size.filter(|&s| s > 0)?;
    let used = used.unwrap_or(0);
    Some(format!(
        "{}/{}",
        format_compact_tokens(used),
        format_compact_tokens(size)
    ))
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

/// Contagem para o rótulo: total, em execução e com erro.
fn counts(chat: &crate::state::Chat, tasks: &[SubagentInfo]) -> (usize, usize, usize) {
    let statuses = tasks
        .iter()
        .map(|s| s.status)
        .chain(chat.native_agents.iter().filter_map(|s| s.status));
    (
        tasks.len() + chat.native_agents.len(),
        statuses
            .clone()
            .filter(|s| *s == SubagentStatus::Working)
            .count(),
        statuses.filter(|s| *s == SubagentStatus::Failed).count(),
    )
}

fn summary_label(total: usize, running: usize, failures: usize) -> String {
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
    label
}

fn tone(running: usize, failures: usize, theme: Theme) -> u32 {
    if running > 0 {
        theme.info
    } else if failures > 0 {
        theme.bad
    } else {
        theme.mut_
    }
}

/// Card flutuante com o que está rodando; o clique abre a janela de detalhes.
pub(super) fn subagents_card(
    thread: &flux_protocol::Thread,
    chat: &crate::state::Chat,
    tasks: &[SubagentInfo],
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Option<AnyElement> {
    let (total, running, failures) = counts(chat, tasks);
    if total == 0 {
        return None;
    }
    let color = tone(running, failures, theme);
    let tid = thread.id.clone();
    let header = div()
        .flex()
        .items_center()
        .gap_2()
        .child(if running > 0 && !cx.reduce_motion() {
            spinner(
                SharedString::from(format!("agent-progress-{tid}")),
                14.,
                color,
            )
        } else {
            icon("agent", 14., color).into_any_element()
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(summary_label(total, running, failures)),
        )
        .child(icon("chevron-right", 12., theme.mut_));
    let working = tasks
        .iter()
        .filter(|t| t.status == SubagentStatus::Working)
        .map(|t| format!("{} · {}", t.title, status_line(t)))
        .chain(
            chat.native_agents
                .iter()
                .filter(|t| t.status == Some(SubagentStatus::Working))
                .map(|t| t.title.clone()),
        );
    let lines: Vec<_> = working
        .take(3)
        .map(|line| {
            div()
                .pl(px(22.))
                .truncate()
                .text_color(rgb(theme.mut_))
                .child(line)
        })
        .collect();
    Some(
        div()
            .id(SharedString::from(format!("agent-toggle-{tid}")))
            .debug_selector(|| "agent-toggle".into())
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(3.))
            .mb_2()
            .px_3()
            .py_2()
            .rounded(px(crate::theme::radius::LG))
            .border_1()
            .border_color(rgb(theme.line))
            .bg(rgb(theme.raise))
            .shadow(shadow())
            .text_size(px(12.))
            .text_color(rgb(theme.fg))
            .cursor_pointer()
            .hover(|c| c.border_color(rgb(theme.focus)))
            .child(header)
            .children(lines)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.agents_window = Some(tid.clone());
                cx.notify();
            }))
            .into_any_element(),
    )
}

/// Janela com tudo o que cada subagente da conversa fez ou está fazendo.
pub(crate) fn agents_window(
    thread: &flux_protocol::Thread,
    chat: &crate::state::Chat,
    tasks: &[SubagentInfo],
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    use SubagentStatus::*;
    let (total, running, failures) = counts(chat, tasks);
    let mut rows: Vec<AnyElement> = Vec::new();
    for working in [true, false] {
        for task in tasks
            .iter()
            .rev()
            .filter(|t| (t.status == Working) == working)
        {
            rows.push(agent_row(task, theme, cx));
            let detail = match task.status {
                Failed => task.error.as_deref(),
                Completed => task.summary.as_deref(),
                Working | Cancelled => None,
            };
            if let Some(text) = detail.map(str::trim).filter(|t| !t.is_empty()) {
                rows.push(
                    div()
                        .pl(px(47.))
                        .pr_2()
                        .pb_2()
                        .text_color(rgb(theme.mut_))
                        .child(text.to_owned())
                        .into_any_element(),
                );
            }
        }
        for entry in chat
            .native_agents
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
            rows.push(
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
                    .child(div().flex_none().text_color(rgb(color)).child(status))
                    .into_any_element(),
            );
        }
    }

    let close = div()
        .id("agents-window-close")
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(24.))
        .rounded(px(crate::theme::radius::MD))
        .cursor_pointer()
        .hover(|b| b.bg(rgb(theme.hover)))
        .child(icon("x", 13., theme.mut_))
        .on_click(cx.listener(|this, _, _, cx| {
            this.agents_window = None;
            cx.notify();
        }));
    let panel = div()
        .id("agents-window")
        .debug_selector(|| "agents-window".into())
        .flex()
        .flex_col()
        .w(px(640.))
        .max_w(relative(0.92))
        .max_h(relative(0.8))
        .rounded(px(crate::theme::radius::XL))
        .border_1()
        .border_color(rgb(theme.line))
        .bg(rgb(theme.pane))
        .shadow(shadow())
        .text_size(px(12.))
        .text_color(rgb(theme.fg))
        // O clique dentro da janela não a fecha.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(rgb(theme.line))
                .child(icon("agent", 14., tone(running, failures, theme)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(summary_label(total, running, failures)),
                )
                .child(close),
        )
        .child(
            div()
                .id("agents-window-list")
                .flex()
                .flex_col()
                .min_h_0()
                .overflow_y_scroll()
                .p_2()
                .children(rows),
        );
    div()
        .id("agents-window-backdrop")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .occlude()
        .bg(rgba(crate::theme::fixed::SCRIM))
        .on_click(cx.listener(|this, _, _, cx| {
            this.agents_window = None;
            cx.notify();
        }))
        .child(panel)
        .into_any_element()
}

fn shadow() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: rgba(crate::theme::fixed::SCRIM).into(),
        offset: point(px(0.), px(6.)),
        blur_radius: px(18.),
        spread_radius: px(0.),
        inset: false,
    }]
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
            this.agents_window = None;
            this.open_linked_thread(&child_id, window, cx);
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

#[cfg(test)]
mod tests {
    use flux_protocol::{SubagentInfo, SubagentStatus};

    use super::{agent_tooltip, format_context, status_line};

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
