//! Subagentes da conversa: uma pílula para cada um acima do campo de mensagem, e a janela
//! com o chat próprio do subagente.

use crate::components::spinner;
use std::cell::RefCell;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flux_protocol::{SubagentInfo, SubagentStatus, tr};
use gpui_kit::{
    Animation, AnimationExt, AnyElement, BoxShadow, Context, FontWeight, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    component::tooltip::Tooltip, div, point, prelude::FluentBuilder, px, relative, rgb, rgba,
};

use crate::{
    components::icon,
    motion,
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

fn status_color(status: Option<SubagentStatus>, theme: Theme) -> u32 {
    match status {
        Some(SubagentStatus::Working) => theme.info,
        Some(SubagentStatus::Completed) => theme.ok,
        Some(SubagentStatus::Failed) => theme.bad,
        Some(SubagentStatus::Cancelled) | None => theme.mut_,
    }
}

fn status_mark(
    status: Option<SubagentStatus>,
    spin_id: String,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let color = status_color(status, theme);
    match status {
        Some(SubagentStatus::Working) if !cx.reduce_motion() => {
            spinner(SharedString::from(spin_id), 13., color)
        }
        Some(SubagentStatus::Completed) => icon("check", 13., color).into_any_element(),
        Some(SubagentStatus::Failed | SubagentStatus::Cancelled) => {
            icon("x", 13., color).into_any_element()
        }
        _ => icon("agent", 13., color).into_any_element(),
    }
}

/// Nome curto: o papel quando diz algo, senão o título da tarefa.
fn short_name(info: &SubagentInfo) -> String {
    if info.role.is_empty() || info.role == "Subagente" {
        info.title.clone()
    } else {
        info.role.clone()
    }
}

fn pill(theme: Theme, id: SharedString) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(7.))
        .h(px(28.))
        .max_w(px(220.))
        .px(px(11.))
        .rounded_full()
        .border_1()
        .border_color(rgb(theme.line))
        .bg(rgb(theme.raise))
        .text_size(px(12.))
        .text_color(rgb(theme.fg))
}

/// Quanto uma pílula leva para surgir e para sumir.
const FADE: Duration = Duration::from_millis(600);

#[derive(Clone)]
struct PillData {
    key: String,
    /// Conversa do subagente; sem ela a pílula não é clicável.
    child: Option<String>,
    label: String,
    tip: String,
    time: Option<String>,
}

struct Trailed {
    data: PillData,
    shown: Instant,
    left: Option<Instant>,
}

impl Trailed {
    fn opacity(&self, now: Instant) -> f32 {
        let part = |since: Instant| {
            (now.saturating_duration_since(since).as_secs_f32() / FADE.as_secs_f32()).min(1.)
        };
        // Quem termina ainda surgindo sai da opacidade em que estava.
        match self.left {
            Some(left) => {
                let reached = (left.saturating_duration_since(self.shown).as_secs_f32()
                    / FADE.as_secs_f32())
                .min(1.);
                reached * (1. - part(left))
            }
            None => part(self.shown),
        }
    }

    fn fading(&self, now: Instant) -> bool {
        self.left.is_some() || now.saturating_duration_since(self.shown) < FADE
    }
}

/// Lembra as pílulas desenhadas, para a que terminou sair esmaecendo no mesmo lugar.
#[derive(Default)]
pub(crate) struct PillTrail(Vec<Trailed>);

impl PillTrail {
    fn follow(&mut self, current: Vec<PillData>, still: bool, now: Instant) {
        let mut current: Vec<Option<PillData>> = current.into_iter().map(Some).collect();
        for item in &mut self.0 {
            let found = current
                .iter_mut()
                .find(|d| d.as_ref().is_some_and(|d| d.key == item.data.key))
                .and_then(Option::take);
            match found {
                Some(data) => {
                    item.data = data;
                    if item.left.take().is_some() {
                        item.shown = now;
                    }
                }
                None => {
                    item.left.get_or_insert(now);
                }
            }
        }
        self.0.retain(|item| {
            item.left
                .is_none_or(|left| !still && now.saturating_duration_since(left) < FADE)
        });
        self.0
            .extend(current.into_iter().flatten().map(|data| Trailed {
                data,
                shown: now,
                left: None,
            }));
    }
}

/// Uma pílula por subagente em execução, lado a lado; o clique abre o chat dele.
pub(super) fn subagent_pills(
    thread: &flux_protocol::Thread,
    chat: &crate::state::Chat,
    tasks: &[SubagentInfo],
    trail: &RefCell<PillTrail>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Option<AnyElement> {
    use SubagentStatus::Working;
    let mut current: Vec<PillData> = tasks
        .iter()
        .filter(|t| t.status == Working)
        .map(|task| PillData {
            key: task.task_id.clone(),
            child: Some(task.child_thread_id.clone()),
            label: short_name(task),
            tip: format!(
                "{}\n{}\n{}",
                task.title,
                status_line(task),
                agent_tooltip(task)
            ),
            time: Some(duration(
                task.finished_at.unwrap_or_else(now) - task.started_at,
            )),
        })
        .collect();
    // O provedor pode informar só a chamada, sem uma conversa navegável.
    current.extend(
        chat.native_agents
            .iter()
            .enumerate()
            .filter(|(_, e)| e.status == Some(Working))
            .map(|(i, entry)| PillData {
                key: format!("native-{i}-{}", entry.title),
                child: None,
                label: entry.title.clone(),
                tip: format!(
                    "{} · {}",
                    entry.title,
                    entry.model.as_deref().unwrap_or(&thread.provider_id)
                ),
                time: None,
            }),
    );
    let still = cx.reduce_motion();
    let at = Instant::now();
    let mut trail = trail.borrow_mut();
    trail.follow(current, still, at);
    if trail.0.is_empty() {
        return None;
    }
    let mut latest = None;
    let pills: Vec<AnyElement> = trail
        .0
        .iter()
        .map(|item| {
            if !still && item.fading(at) {
                latest = latest.max(Some(item.left.unwrap_or(item.shown)));
            }
            let PillData {
                key,
                child,
                label,
                tip,
                time,
            } = item.data.clone();
            let opacity = if still { 1. } else { item.opacity(at) };
            let selector = match child {
                Some(_) => format!("agent-pill-{key}"),
                None => "native-agent-entry".to_owned(),
            };
            pill(theme, SharedString::from(format!("agent-pill-{key}")))
                .debug_selector(move || selector)
                .opacity(opacity)
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .when_some(child, |pill, child| {
                    pill.cursor_pointer()
                        .hover(|p| p.border_color(rgb(theme.focus)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_agent_window(&child, window, cx);
                        }))
                })
                .child(status_mark(
                    Some(Working),
                    format!("pill-spin-{key}"),
                    theme,
                    cx,
                ))
                .child(div().min_w_0().truncate().child(label))
                .children(
                    time.map(|time| div().flex_none().text_color(rgb(theme.mut_)).child(time)),
                )
                .into_any_element()
        })
        .collect();
    // Relógio vazio que pede os quadros enquanto alguma pílula muda de opacidade.
    let clock = latest.map(|since| {
        div().with_animation(
            SharedString::from(format!("pill-clock-{}-{since:?}", thread.id)),
            Animation::new(FADE + Duration::from_millis(100)),
            |clock, _| clock,
        )
    });
    Some(
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .flex_none()
            .gap(px(6.))
            .mb_2()
            .max_h(px(96.))
            .overflow_hidden()
            .children(pills)
            .children(clock)
            .into_any_element(),
    )
}

/// Janela com o chat do próprio subagente: acompanhar a tarefa ou falar direto com ele.
pub(crate) fn agent_window(
    info: &SubagentInfo,
    body: Option<AnyElement>,
    closing: bool,
    anim: u64,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let working = info.status == SubagentStatus::Working;
    let task_id = info.task_id.clone();
    let child = info.child_thread_id.clone();
    let model = info.model.as_deref().unwrap_or(&info.provider);
    let mut meta = vec![model.to_owned()];
    meta.push(duration(
        info.finished_at.unwrap_or_else(now) - info.started_at,
    ));
    meta.extend(format_context(info.context_used, info.context_size));

    let button = |id: &'static str, name: &'static str, tip: &'static str| {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(26.))
            .rounded(px(crate::theme::radius::MD))
            .cursor_pointer()
            .hover(|b| b.bg(rgb(theme.hover)))
            .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
            .child(icon(name, 13., theme.mut_))
    };
    let header = div()
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(rgb(theme.line))
        .child(status_mark(
            Some(info.status),
            format!("window-spin-{task_id}"),
            theme,
            cx,
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(short_name(info)),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(11.))
                .font_family(MONO_FONT)
                .text_color(rgb(theme.mut_))
                .child(meta.join(" · ")),
        )
        .when(working, |h| {
            h.child(
                div()
                    .id("agent-window-cancel")
                    .flex_none()
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(rgb(theme.bad))
                    .child(tr!("Cancelar tarefa", "Cancel task"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.store
                            .update(cx, |s, cx| s.cancel_subagent(&task_id, cx));
                    })),
            )
        })
        .child(
            button(
                "agent-window-open",
                "side-right",
                tr!("Abrir como conversa", "Open as a chat"),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.agent_window = None;
                this.open_linked_thread(&child, window, cx);
            })),
        )
        .child(
            button("agent-window-close", "x", tr!("Fechar  Esc", "Close  Esc"))
                .on_click(cx.listener(|this, _, _, cx| this.close_agent_window(cx))),
        );

    let panel = div()
        .id("agent-window")
        .debug_selector(|| "agent-window".into())
        .flex()
        .flex_col()
        .w(px(760.))
        .max_w(relative(0.94))
        .h(relative(0.84))
        .rounded(px(crate::theme::radius::XL))
        .border_1()
        .border_color(rgb(theme.line))
        .bg(rgb(theme.pane))
        .shadow(shadow())
        .overflow_hidden()
        .text_color(rgb(theme.fg))
        // O clique dentro da janela não a fecha.
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(header)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .px_2()
                .child(body.unwrap_or_else(|| {
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.5))
                        .text_color(rgb(theme.mut_))
                        .child(tr!("Carregando conversa…", "Loading chat…"))
                        .into_any_element()
                })),
        )
        // Sobe e aparece ao abrir; faz o caminho inverso ao fechar.
        .relative()
        .with_animation(
            SharedString::from(format!("agent-window-{anim}-{closing}")),
            motion::anim(if closing {
                motion::CLOSE_MS
            } else {
                motion::REVEAL_MS
            }),
            move |panel, delta| {
                let open = if closing { 1. - delta } else { delta };
                panel.top(px(18. * (1. - open))).opacity(open)
            },
        );
    div()
        .id("agent-window-backdrop")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .occlude()
        .bg(rgba(crate::theme::fixed::SCRIM))
        .on_click(cx.listener(|this, _, _, cx| this.close_agent_window(cx)))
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

#[cfg(test)]
mod trail_tests {
    use super::*;

    #[core::prelude::v1::test]
    fn pill_fades_in_and_out_in_600ms() {
        let data = || PillData {
            key: "a".into(),
            child: None,
            label: "Revisor".into(),
            tip: String::new(),
            time: None,
        };
        let ms = Duration::from_millis;
        let start = Instant::now();
        let mut trail = PillTrail::default();
        trail.follow(vec![data()], false, start);
        assert_eq!(trail.0[0].opacity(start), 0.);
        assert!((trail.0[0].opacity(start + ms(300)) - 0.5).abs() < 0.01);
        assert_eq!(trail.0[0].opacity(start + ms(600)), 1.);

        let done = start + ms(2000);
        trail.follow(Vec::new(), false, done);
        trail.follow(Vec::new(), false, done + ms(300));
        assert!((trail.0[0].opacity(done + ms(300)) - 0.5).abs() < 0.01);
        trail.follow(Vec::new(), false, done + ms(600));
        assert!(trail.0.is_empty(), "não saiu");

        trail.follow(vec![data()], true, done);
        trail.follow(Vec::new(), true, done);
        assert!(trail.0.is_empty(), "movimento reduzido ainda anima");
    }
}
