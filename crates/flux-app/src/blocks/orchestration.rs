//! Visualização premium da orquestração na sidebar direita (mockup v24).
//! Exibe apenas estados e nós reais de `visible_subagents` e da thread pai, sem progresso fabricado.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use flux_protocol::{AgentState, OrchestratorSpec, SubagentInfo, SubagentStatus, Thread};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    blocks::{
        chat::provider_icon,
        mascot::{MascotMood, flux_mascot},
    },
    components::icon,
    motion::should_animate_continuous,
    shell::{Shell, right_panel::RightPanelMode},
    theme::{MONO_FONT, Theme},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrchPhase {
    Idle,
    Running,
    Done,
    Error,
}

impl OrchPhase {
    pub fn mascot_mood(self) -> MascotMood {
        match self {
            Self::Idle => MascotMood::Idle,
            Self::Running => MascotMood::Speaking,
            Self::Done => MascotMood::Done,
            Self::Error => MascotMood::Error,
        }
    }
}

pub fn orch_phase(list: &[SubagentInfo]) -> OrchPhase {
    if list.is_empty() {
        OrchPhase::Idle
    } else if list.iter().any(|s| s.status == SubagentStatus::Working) {
        OrchPhase::Running
    } else if list.iter().all(|s| s.status == SubagentStatus::Completed) {
        OrchPhase::Done
    } else {
        OrchPhase::Error
    }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn format_duration(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {}s", secs / 60, secs % 60)
    }
}

fn total_elapsed(list: &[SubagentInfo]) -> String {
    let start = list.iter().map(|s| s.started_at).min().unwrap_or_default();
    let end = list
        .iter()
        .map(|s| s.finished_at.unwrap_or_else(now_secs))
        .max()
        .unwrap_or(start);
    format_duration(end - start)
}

fn completed_count(list: &[SubagentInfo]) -> usize {
    list.iter()
        .filter(|s| s.status == SubagentStatus::Completed)
        .count()
}

fn clean_line(text: &str) -> Option<String> {
    text.lines()
        .map(|l| l.replace("**", "").replace('`', "").trim().to_owned())
        .find(|l| !l.is_empty())
}

fn subagent_status_line(info: &SubagentInfo) -> String {
    let (raw, fallback) = match info.status {
        SubagentStatus::Working => (&info.last_action, "Executando…"),
        SubagentStatus::Failed => (&info.error, "Falha na execução"),
        SubagentStatus::Cancelled => (&None, "Cancelado"),
        SubagentStatus::Completed => (&info.summary, "Concluído"),
    };
    raw.as_deref()
        .and_then(clean_line)
        .unwrap_or_else(|| fallback.to_owned())
}

fn subagent_tooltip(info: &SubagentInfo, click_hint: Option<&str>) -> String {
    let head = match info.model.as_deref().filter(|m| !m.is_empty()) {
        Some(m) => format!("{}/{m}", info.provider),
        None => info.provider.clone(),
    };
    let mut parts = vec![head];
    if let Some(eff) = info.effort.as_deref().filter(|e| !e.is_empty()) {
        parts.push(eff.to_owned());
    }
    if info.isolation == "worktree" {
        parts.push("worktree".into());
    }
    let detail = subagent_status_line(info);
    let mut tip = format!("{} · {}", parts.join(" · "), detail);
    if let Some(hint) = click_hint {
        tip.push_str(&format!("\n{hint}"));
    }
    tip
}

/// Snapshot puro do estado real da orquestração para a conversa em foco.
#[derive(Debug, Clone)]
pub struct OrchSnapshot {
    pub phase: OrchPhase,
    pub title: String,
    pub pill: String,
    pub subtitle: String,
    pub ticker: String,
    pub planner_label: String,
    pub planner_sub: String,
    pub planner_done: bool,
    pub planner_error: bool,
    pub planner_thread_id: Option<String>,
    pub subagents: Vec<SubagentInfo>,
    pub openable_threads: Vec<String>,
}

impl OrchSnapshot {
    pub fn build(
        thread: Option<&Thread>,
        spec: Option<&OrchestratorSpec>,
        subagents: &[SubagentInfo],
        openable_threads: Vec<String>,
    ) -> Self {
        let phase = orch_phase(subagents);
        let done = completed_count(subagents);
        let total = subagents.len();
        let failed = total.saturating_sub(done);

        let title = spec
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "Orquestração".into());
        let pill = match phase {
            OrchPhase::Idle => "0".into(),
            OrchPhase::Running | OrchPhase::Done => format!("{done}/{total}"),
            OrchPhase::Error => {
                if failed == 1 {
                    "1 falha".into()
                } else {
                    format!("{failed} falhas")
                }
            }
        };
        let subtitle = match phase {
            OrchPhase::Idle => "Ociosa · aguardando delegação".into(),
            OrchPhase::Running => "Executando · fechar não para os agentes".into(),
            OrchPhase::Done => format!("Concluída · {}", total_elapsed(subagents)),
            OrchPhase::Error => "Falha · revisar".into(),
        };

        let ticker = if let Some(active) = subagents.iter().find(|s| s.status == SubagentStatus::Working) {
            let role = short_role(active);
            format!("{role} · {}", subagent_status_line(active))
        } else if let Some(err) = subagents.iter().find(|s| s.status == SubagentStatus::Failed) {
            let role = short_role(err);
            format!("{role} · {}", subagent_status_line(err))
        } else if let Some(last) = subagents.last() {
            format!("{} · {}", short_role(last), total_elapsed(subagents))
        } else {
            "Sem delegação ativa".into()
        };

        let planner_label = if let Some(spec) = spec {
            let m = spec
                .planner
                .model
                .as_deref()
                .filter(|m| !m.is_empty())
                .unwrap_or(spec.planner.provider.as_str());
            format!("Planejador · {m}")
        } else if let Some(t) = thread {
            format!("Planejador · {}", t.provider_id)
        } else {
            "Planejador".into()
        };

        let (planner_sub, planner_done, planner_error) = match thread.map(|t| t.state) {
            Some(AgentState::Error) => ("erro".into(), false, true),
            Some(AgentState::Working) if !subagents.is_empty() => ("orquestrando".into(), true, false),
            Some(AgentState::Working) => ("trabalhando".into(), false, false),
            Some(AgentState::WaitingApproval | AgentState::WaitingInput) => ("aguardando você".into(), false, false),
            Some(AgentState::Done) | Some(AgentState::Idle) if !subagents.is_empty() => {
                ("plano pronto".into(), true, false)
            }
            _ => ("aguardando".into(), false, false),
        };

        Self {
            phase,
            title,
            pill,
            subtitle,
            ticker,
            planner_label,
            planner_sub,
            planner_done,
            planner_error,
            planner_thread_id: thread.map(|t| t.id.clone()),
            subagents: subagents.to_vec(),
            openable_threads,
        }
    }

    /// Resolve o destino clicável real para um subagente (prioriza `child_thread_id` se existir em `threads`).
    pub fn link_for_subagent(&self, info: &SubagentInfo) -> Option<(String, &'static str)> {
        if self.openable_threads.iter().any(|id| id == &info.child_thread_id) {
            Some((info.child_thread_id.clone(), "Clique para abrir tarefa vinculada"))
        } else if self.openable_threads.iter().any(|id| id == &info.parent_thread_id) {
            Some((info.parent_thread_id.clone(), "Clique para abrir conversa vinculada"))
        } else {
            None
        }
    }

    pub fn pill_text(&self) -> String {
        match self.phase {
            OrchPhase::Idle => "Orquestração".into(),
            OrchPhase::Running | OrchPhase::Done => format!("Orquestração · {}", self.pill),
            OrchPhase::Error => "Orquestração · falha".into(),
        }
    }
}

fn short_role(info: &SubagentInfo) -> &str {
    if !info.role.trim().is_empty() && info.role != "Subagente" {
        info.role.trim()
    } else if !info.title.trim().is_empty() {
        info.title.trim()
    } else {
        info.provider.as_str()
    }
}

/// Avalia um ponto ao longo de uma curva de Bézier cúbica (`t` em `0..=1`).
fn cubic_pt(
    p0: (f32, f32),
    c1: (f32, f32),
    c2: (f32, f32),
    p3: (f32, f32),
    t: f32,
) -> (f32, f32) {
    let u = 1.0 - t;
    let uu = u * u;
    let uuu = uu * u;
    let tt = t * t;
    let ttt = tt * t;
    (
        uuu * p0.0 + 3.0 * uu * t * c1.0 + 3.0 * u * tt * c2.0 + ttt * p3.0,
        uuu * p0.1 + 3.0 * uu * t * c1.1 + 3.0 * u * tt * c2.1 + ttt * p3.1,
    )
}

fn paint_edge_flow(
    window: &mut Window,
    ox: f32,
    oy: f32,
    p0: (f32, f32),
    c1: (f32, f32),
    c2: (f32, f32),
    p3: (f32, f32),
    status: SubagentStatus,
    t_secs: f32,
    animate: bool,
    theme: Theme,
) {
    let mut base = PathBuilder::stroke(px(1.5));
    base.move_to(point(px(ox + p0.0), px(oy + p0.1)));
    base.cubic_bezier_to(
        point(px(ox + p3.0), px(oy + p3.1)),
        point(px(ox + c1.0), px(oy + c1.1)),
        point(px(ox + c2.0), px(oy + c2.1)),
    );
    if let Ok(path) = base.build() {
        window.paint_path(path, rgb(theme.line));
    }

    match status {
        SubagentStatus::Completed => {
            let mut b = PathBuilder::stroke(px(2.0));
            b.move_to(point(px(ox + p0.0), px(oy + p0.1)));
            b.cubic_bezier_to(
                point(px(ox + p3.0), px(oy + p3.1)),
                point(px(ox + c1.0), px(oy + c1.1)),
                point(px(ox + c2.0), px(oy + c2.1)),
            );
            if let Ok(path) = b.build() {
                window.paint_path(path, rgba((theme.ok << 8) | 0xa8));
            }
        }
        SubagentStatus::Failed => {
            let mut b = PathBuilder::stroke(px(1.8)).dash_array(&[px(4.), px(4.)]);
            b.move_to(point(px(ox + p0.0), px(oy + p0.1)));
            b.cubic_bezier_to(
                point(px(ox + p3.0), px(oy + p3.1)),
                point(px(ox + c1.0), px(oy + c1.1)),
                point(px(ox + c2.0), px(oy + c2.1)),
            );
            if let Ok(path) = b.build() {
                window.paint_path(path, rgba((theme.bad << 8) | 0xd8));
            }
        }
        SubagentStatus::Working => {
            let mut b = PathBuilder::stroke(px(2.0));
            b.move_to(point(px(ox + p0.0), px(oy + p0.1)));
            b.cubic_bezier_to(
                point(px(ox + p3.0), px(oy + p3.1)),
                point(px(ox + c1.0), px(oy + c1.1)),
                point(px(ox + c2.0), px(oy + c2.1)),
            );
            if let Ok(path) = b.build() {
                window.paint_path(path, rgba((theme.acc << 8) | 0x60));
            }
            // Dois segmentos luminosos viajando suavemente pela curva enquanto executa.
            let phase = if animate { (t_secs / 1.15).fract() } else { 0.45 };
            for offset in [0.0, 0.5] {
                let start = (phase + offset).fract();
                let mut seg = PathBuilder::stroke(px(2.4));
                let steps = 8;
                let mut started = false;
                for i in 0..=steps {
                    let s = start + (i as f32 / steps as f32) * 0.20;
                    if s > 1.0 {
                        break;
                    }
                    let (x, y) = cubic_pt(p0, c1, c2, p3, s);
                    let pt = point(px(ox + x), px(oy + y));
                    if !started {
                        seg.move_to(pt);
                        started = true;
                    } else {
                        seg.line_to(pt);
                    }
                }
                if started && let Ok(path) = seg.build() {
                    window.paint_path(path, rgb(theme.acc));
                }
            }
        }
        SubagentStatus::Cancelled => {}
    }
}

fn paint_arc(
    window: &mut Window,
    cx: f32,
    cy: f32,
    radius: f32,
    start_deg: f32,
    sweep_deg: f32,
    stroke_w: f32,
    color: Hsla,
) {
    let mut b = PathBuilder::stroke(px(stroke_w));
    let steps = 16;
    for i in 0..=steps {
        let a = (start_deg + sweep_deg * (i as f32 / steps as f32)).to_radians();
        let p = point(px(cx + a.cos() * radius), px(cy + a.sin() * radius));
        if i == 0 {
            b.move_to(p);
        } else {
            b.line_to(p);
        }
    }
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

fn paint_circle_stroke(
    window: &mut Window,
    cx: f32,
    cy: f32,
    radius: f32,
    stroke_w: f32,
    color: Hsla,
) {
    paint_arc(window, cx, cy, radius, 0.0, 360.0, stroke_w, color);
}

/// Pílula discreta na barra de abas para reabrir a visualização de Orquestração sem parar agentes.
pub(crate) fn orch_reopen_pill(
    snap: &OrchSnapshot,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let dot_color = match snap.phase {
        OrchPhase::Idle => theme.mut_,
        OrchPhase::Running => theme.acc,
        OrchPhase::Done => theme.ok,
        OrchPhase::Error => theme.bad,
    };
    let border_color = if snap.phase == OrchPhase::Running {
        rgba((theme.acc << 8) | 0x73)
    } else {
        rgb(theme.line).into()
    };
    div()
        .id("orch-reopen-pill")
        .debug_selector(|| "orch-reopen-pill".to_owned())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(26.))
        .px(px(9.))
        .rounded_full()
        .border_1()
        .border_color(border_color)
        .bg(rgb(theme.pane))
        .text_size(px(11.5))
        .text_color(rgb(theme.fg))
        .cursor_pointer()
        .hover(|h| h.bg(rgb(theme.hover)).border_color(rgb(theme.focus)))
        .tooltip(|window, cx| {
            Tooltip::new("Reabrir visualização de orquestração (agentes continuam ativos)")
                .build(window, cx)
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(|this, _, window, cx| {
            this.open_orch_panel(window, cx);
        }))
        .child(div().size(px(7.)).rounded_full().bg(rgb(dot_color)))
        .child(snap.pill_text())
        .into_any_element()
}

/// Painel completo de orquestração na sidebar direita.
#[allow(clippy::too_many_arguments)]
pub(crate) fn orchestration_panel_view(
    snap: &OrchSnapshot,
    anim_start: Instant,
    reduced_motion: bool,
    window_active: bool,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let animate = should_animate_continuous(reduced_motion, window_active, true);
    let sub_count = snap.subagents.len();
    let stage_w = 340.0_f32;
    let plan_y = 48.0_f32;

    // Coordenadas reais dos subagentes (0 = somente Planejador; 1 = centralizado; 2 = lado a lado; 3+ = grade).
    let rows = if sub_count == 0 {
        0
    } else {
        sub_count.div_ceil(2)
    };
    let row_gap = 96.0_f32;
    let first_row_y = 148.0_f32;
    let mut node_coords: Vec<(f32, f32)> = Vec::with_capacity(sub_count);
    for idx in 0..sub_count {
        let r = idx / 2;
        let items_in_row = if r == rows - 1 && sub_count % 2 == 1 {
            1
        } else {
            2
        };
        let x = if items_in_row == 1 {
            stage_w * 0.5
        } else if idx % 2 == 0 {
            stage_w * 0.26
        } else {
            stage_w * 0.74
        };
        node_coords.push((x, first_row_y + r as f32 * row_gap));
    }
    let synth_y = first_row_y + rows.saturating_sub(1) as f32 * row_gap + 122.0;
    let stage_h = if sub_count == 0 {
        164.0
    } else {
        synth_y + 42.0
    };

    let planner_color = if snap.planner_error {
        theme.bad
    } else if snap.planner_done {
        theme.ok
    } else {
        theme.mut_
    };
    let planner_border = if snap.planner_error {
        theme.bad
    } else if snap.planner_done {
        theme.ok
    } else {
        theme.line
    };

    let sub_statuses: Vec<SubagentStatus> = snap.subagents.iter().map(|s| s.status).collect();
    let coords_for_paint = node_coords.clone();
    let any_working = snap.phase == OrchPhase::Running;

    let bg_canvas = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let ox = f32::from(bounds.origin.x) + (f32::from(bounds.size.width) - stage_w) * 0.5;
            let oy = f32::from(bounds.origin.y);
            let live = should_animate_continuous(reduced_motion, window.is_window_active(), true);
            let t = if live {
                anim_start.elapsed().as_secs_f32()
            } else {
                0.0
            };

            // Grade pontilhada sutil ao fundo.
            let dot_col = if theme.dark {
                rgba(0xdfe3ea1a)
            } else {
                rgba(0x141a2414)
            };
            let bw = f32::from(bounds.size.width);
            let bh = f32::from(bounds.size.height);
            let step = 20.0_f32;
            let mut y = 10.0;
            while y < bh - 6.0 {
                let mut x = 10.0;
                while x < bw - 6.0 {
                    window.paint_quad(fill(
                        Bounds {
                            origin: point(px(f32::from(bounds.origin.x) + x), px(f32::from(bounds.origin.y) + y)),
                            size: size(px(1.5), px(1.5)),
                        },
                        dot_col,
                    ));
                    x += step;
                }
                y += step;
            }

            // Curvas Bézier e anéis animados dos nós reais.
            for (idx, &(nx, ny)) in coords_for_paint.iter().enumerate() {
                let st = sub_statuses[idx];
                paint_edge_flow(
                    window,
                    ox,
                    oy,
                    (stage_w * 0.5, plan_y + 24.0),
                    (stage_w * 0.5, plan_y + 58.0),
                    (nx, ny - 54.0),
                    (nx, ny - 26.0),
                    st,
                    t,
                    live,
                    theme,
                );
                paint_edge_flow(
                    window,
                    ox,
                    oy,
                    (nx, ny + 48.0),
                    (nx, synth_y - 42.0),
                    (stage_w * 0.5, synth_y - 52.0),
                    (stage_w * 0.5, synth_y - 22.0),
                    st,
                    t,
                    live,
                    theme,
                );
                // Conector horizontal discreto entre pares na mesma linha (sem rótulo inventado).
                if idx % 2 == 1 && (coords_for_paint[idx - 1].1 - ny).abs() < 1.0 {
                    let prev_x = coords_for_paint[idx - 1].0;
                    let handoff_col = if st == SubagentStatus::Working {
                        rgba((theme.skill << 8) | 0xb0)
                    } else if st == SubagentStatus::Completed {
                        rgba((theme.ok << 8) | 0x80)
                    } else {
                        rgb(theme.line).into()
                    };
                    let mut hb = PathBuilder::stroke(px(1.4));
                    hb.move_to(point(px(ox + prev_x + 28.0), px(oy + ny)));
                    hb.line_to(point(px(ox + nx - 28.0), px(oy + ny)));
                    if let Ok(path) = hb.build() {
                        window.paint_path(path, handoff_col);
                    }
                }
                if st == SubagentStatus::Working {
                    let cx_ = ox + nx;
                    let cy_ = oy + ny;
                    let halo_p = if live { (t / 2.2).fract() } else { 0.35 };
                    let halo_r = 25.0 + halo_p * 10.0;
                    let halo_a = ((1.0 - halo_p) * 0.55 * 255.0) as u32;
                    paint_circle_stroke(
                        window,
                        cx_,
                        cy_,
                        halo_r,
                        1.2,
                        rgba((theme.acc << 8) | halo_a).into(),
                    );
                    let outer_rot = if live { t * 150.0 } else { -30.0 };
                    let inner_rot = if live { -t * 100.0 } else { 40.0 };
                    paint_arc(
                        window,
                        cx_,
                        cy_,
                        30.0,
                        outer_rot,
                        120.0,
                        1.7,
                        rgb(theme.acc).into(),
                    );
                    paint_arc(
                        window,
                        cx_,
                        cy_,
                        26.0,
                        inner_rot,
                        75.0,
                        1.2,
                        rgba((theme.skill << 8) | 0xc0).into(),
                    );
                }
            }

            if live && any_working {
                window.request_animation_frame();
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full();

    // Nó Planejador
    let plan_w = 188.0_f32;
    let plan_tid = snap.planner_thread_id.clone();
    let plan_clickable = plan_tid.is_some();
    let planner_node = div()
        .id("orch-node-planner")
        .debug_selector(|| "orch-node-planner".to_owned())
        .absolute()
        .left(px((stage_w - plan_w) * 0.5))
        .top(px(plan_y - 24.0))
        .w(px(plan_w))
        .h(px(48.))
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(9.))
        .rounded(px(14.))
        .bg(rgb(theme.raise))
        .border_1()
        .border_color(if snap.planner_done {
            rgba((planner_border << 8) | 0xa6)
        } else {
            rgb(planner_border).into()
        })
        .when(plan_clickable, |d| {
            let tid = plan_tid.unwrap();
            d.cursor_pointer()
                .hover(|h| h.border_color(rgb(theme.focus)))
                .tooltip(|window, cx| {
                    Tooltip::new("Clique para abrir conversa vinculada").build(window, cx)
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_linked_thread(&tid, window, cx);
                }))
        })
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(26.))
                .rounded_full()
                .bg(rgb(theme.pane))
                .border_1()
                .border_color(rgb(theme.line))
                .child(icon("agent", 13., planner_color)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme.fg))
                        .child(snap.planner_label.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px(10.))
                        .text_color(rgb(theme.mut_))
                        .child(snap.planner_sub.clone()),
                ),
        );

    // Nós reais dos subagentes
    let mut sub_nodes: Vec<AnyElement> = Vec::with_capacity(sub_count);
    for (idx, info) in snap.subagents.iter().enumerate() {
        let (nx, ny) = node_coords[idx];
        let (border_col, ic_col, status_txt) = match info.status {
            SubagentStatus::Working => (
                theme.acc,
                theme.acc,
                format!("● {}", format_duration(now_secs() - info.started_at)),
            ),
            SubagentStatus::Completed => (
                theme.ok,
                theme.ok,
                format!(
                    "✓ {}",
                    format_duration(info.finished_at.unwrap_or_else(now_secs) - info.started_at)
                ),
            ),
            SubagentStatus::Failed => (
                theme.bad,
                theme.bad,
                format!(
                    "× {}",
                    format_duration(info.finished_at.unwrap_or_else(now_secs) - info.started_at)
                ),
            ),
            SubagentStatus::Cancelled => (theme.mut_, theme.mut_, "cancelado".into()),
        };
        let link = snap.link_for_subagent(info);
        let tip = subagent_tooltip(info, link.as_ref().map(|(_, h)| *h));
        let role = short_role(info).to_owned();
        let task_id = info.task_id.clone();
        let cancel_id = task_id.clone();
        let is_working = info.status == SubagentStatus::Working;
        let grp = SharedString::from(format!("orch-sub-grp-{task_id}"));

        sub_nodes.push(
            div()
                .id(SharedString::from(format!("orch-node-{task_id}")))
                .debug_selector(move || format!("orch-node-{task_id}"))
                .group(grp.clone())
                .absolute()
                .left(px(nx - 62.0))
                .top(px(ny - 23.0))
                .w(px(124.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(4.))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .when_some(link, |d, (tid, _)| {
                    d.cursor_pointer().on_click(cx.listener(move |this, _, window, cx| {
                        this.open_linked_thread(&tid, window, cx);
                    }))
                })
                .child(
                    div()
                        .relative()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(46.))
                        .rounded_full()
                        .bg(rgb(theme.raise))
                        .border_1()
                        .border_color(if info.status == SubagentStatus::Completed {
                            rgba((border_col << 8) | 0xa6)
                        } else {
                            rgb(border_col).into()
                        })
                        .hover(|h| h.border_color(rgb(theme.focus)))
                        .child(icon(provider_icon(&info.provider), 15., ic_col))
                        .when(is_working, |circle| {
                            circle.child(
                                div()
                                    .id(SharedString::from(format!("orch-cancel-{cancel_id}")))
                                    .invisible()
                                    .group_hover(grp, |b| b.visible())
                                    .absolute()
                                    .top(px(-4.))
                                    .right(px(-6.))
                                    .size(px(18.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_full()
                                    .bg(rgb(theme.pane))
                                    .border_1()
                                    .border_color(rgb(theme.bad))
                                    .cursor_pointer()
                                    .tooltip(|window, cx| Tooltip::new("Cancelar").build(window, cx))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.store
                                            .update(cx, |s, cx| s.cancel_subagent(&cancel_id, cx));
                                    }))
                                    .child(icon("x", 10., theme.bad)),
                            )
                        }),
                )
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_center()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme.fg))
                        .child(role),
                )
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(10.))
                        .text_color(rgb(theme.mut_))
                        .child(status_txt),
                )
                .into_any_element(),
        );
    }

    // Nó Síntese (somente quando há subagentes reais delegados)
    let synth_node = (sub_count > 0).then(|| {
        let (scol, ssub) = match snap.phase {
            OrchPhase::Done => (theme.ok, format!("pronto · {}", total_elapsed(&snap.subagents))),
            OrchPhase::Error => (theme.bad, "interrompido".into()),
            OrchPhase::Running => (theme.line, "aguardando".into()),
            OrchPhase::Idle => (theme.line, "—".into()),
        };
        let ic_col = match snap.phase {
            OrchPhase::Done => theme.ok,
            OrchPhase::Error => theme.bad,
            _ => theme.mut_,
        };
        div()
            .id("orch-node-synth")
            .debug_selector(|| "orch-node-synth".to_owned())
            .absolute()
            .left(px((stage_w - 156.0) * 0.5))
            .top(px(synth_y - 22.0))
            .w(px(156.))
            .h(px(44.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(9.))
            .rounded(px(14.))
            .bg(rgb(theme.raise))
            .border_1()
            .border_color(if snap.phase == OrchPhase::Done {
                rgba((scol << 8) | 0xa0)
            } else {
                rgb(scol).into()
            })
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .rounded_full()
                    .bg(rgb(theme.pane))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .child(icon(
                        if snap.phase == OrchPhase::Error {
                            "x"
                        } else {
                            "check"
                        },
                        11.,
                        ic_col,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme.fg))
                            .child("Síntese"),
                    )
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(10.))
                            .text_color(rgb(theme.mut_))
                            .child(ssub),
                    ),
            )
    });

    let empty_hint = (sub_count == 0).then(|| {
        div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(104.))
            .flex()
            .justify_center()
            .text_size(px(11.5))
            .text_color(rgb(theme.mut_))
            .child("Sem delegação ativa")
    });

    let anim_badge = if reduced_motion {
        Some("Mov. reduzido")
    } else if !window_active || !animate {
        Some("Pausado")
    } else {
        None
    };

    let close_tid = snap.planner_thread_id.clone();

    div()
        .id("rp-orch")
        .debug_selector(|| "rp-orch".to_owned())
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .bg(rgb(theme.pane))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(10.))
                .px(px(14.))
                .py(px(10.))
                .border_b_1()
                .border_color(rgb(theme.line))
                .child(flux_mascot(
                    36.0,
                    snap.phase.mascot_mood(),
                    anim_start,
                    reduced_motion,
                    theme,
                ))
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
                                .gap(px(6.))
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(theme.fg))
                                        .child(snap.title.clone()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .px(px(6.))
                                        .h(px(18.))
                                        .flex()
                                        .items_center()
                                        .rounded_full()
                                        .bg(rgb(theme.raise))
                                        .border_1()
                                        .border_color(rgb(theme.line))
                                        .font_family(MONO_FONT)
                                        .text_size(px(10.))
                                        .text_color(rgb(theme.mut_))
                                        .child(snap.pill.clone()),
                                ),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(rgb(theme.mut_))
                                .child(snap.subtitle.clone()),
                        ),
                ),
        )
        .child(
            div()
                .id("orch-stage-scroll")
                .relative()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .items_center()
                .justify_center()
                .child(bg_canvas)
                .child(
                    div()
                        .relative()
                        .flex_none()
                        .w(px(stage_w))
                        .h(px(stage_h))
                        .child(planner_node)
                        .children(empty_hint)
                        .children(sub_nodes)
                        .children(synth_node),
                ),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .flex_col()
                .gap(px(8.))
                .px(px(12.))
                .py(px(10.))
                .border_t_1()
                .border_color(rgb(theme.line))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(MONO_FONT)
                                .text_size(px(11.))
                                .text_color(rgb(theme.mut_))
                                .child(snap.ticker.clone()),
                        )
                        .when_some(anim_badge, |row, badge| {
                            row.child(
                                div()
                                    .flex_none()
                                    .px(px(6.))
                                    .h(px(18.))
                                    .flex()
                                    .items_center()
                                    .rounded_full()
                                    .bg(rgb(theme.raise))
                                    .border_1()
                                    .border_color(rgb(theme.line))
                                    .text_size(px(10.))
                                    .text_color(rgb(theme.mut_))
                                    .child(badge),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .when(snap.phase == OrchPhase::Error, |row| {
                                    row.children(close_tid.map(|tid| {
                                        div()
                                            .id("orch-dismiss-failed")
                                            .px(px(8.))
                                            .py(px(3.))
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(rgb(theme.bad))
                                            .text_size(px(11.))
                                            .text_color(rgb(theme.bad))
                                            .cursor_pointer()
                                            .hover(|h| h.bg(rgb(theme.hover)))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.close_orchestration(&tid, cx);
                                            }))
                                            .child("Fechar")
                                    }))
                                }),
                        )
                        .child(
                            div()
                                .id("orch-goto-files")
                                .px(px(9.))
                                .py(px(3.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(rgb(theme.line))
                                .bg(rgb(theme.raise))
                                .text_size(px(11.))
                                .text_color(rgb(theme.fg))
                                .cursor_pointer()
                                .hover(|h| h.border_color(rgb(theme.focus)))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.set_right_panel_mode(RightPanelMode::Files, window, cx);
                                }))
                                .child("Arquivos"),
                        ),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_sub(id: &str, status: &str, child_id: &str) -> SubagentInfo {
        serde_json::from_value(serde_json::json!({
            "task_id": id,
            "parent_thread_id": "thr_parent",
            "child_thread_id": child_id,
            "title": "Revisar painel",
            "role": "Revisor",
            "provider": "claude",
            "isolation": "shared",
            "status": status,
            "started_at": 100,
            "finished_at": 114,
            "last_action": "Lendo shell.rs"
        }))
        .expect("subagente válido")
    }

    #[core::prelude::v1::test]
    fn snapshot_reflects_idle_running_done_and_error_without_fake_nodes() {
        let idle = OrchSnapshot::build(None, None, &[], vec![]);
        assert_eq!(idle.phase, OrchPhase::Idle);
        assert!(idle.subagents.is_empty());
        assert_eq!(idle.ticker, "Sem delegação ativa");
        assert_eq!(idle.pill_text(), "Orquestração");

        let running = OrchSnapshot::build(
            None,
            None,
            &[mk_sub("1", "completed", "sub_1"), mk_sub("2", "working", "sub_2")],
            vec!["thr_parent".into()],
        );
        assert_eq!(running.phase, OrchPhase::Running);
        assert_eq!(running.pill, "1/2");
        assert_eq!(running.pill_text(), "Orquestração · 1/2");
        assert!(running.ticker.contains("Lendo shell.rs"));

        let done = OrchSnapshot::build(
            None,
            None,
            &[mk_sub("1", "completed", "sub_1"), mk_sub("2", "completed", "sub_2")],
            vec!["thr_parent".into()],
        );
        assert_eq!(done.phase, OrchPhase::Done);
        assert_eq!(done.pill, "2/2");

        let err = OrchSnapshot::build(
            None,
            None,
            &[mk_sub("1", "failed", "sub_1")],
            vec!["thr_parent".into()],
        );
        assert_eq!(err.phase, OrchPhase::Error);
        assert_eq!(err.pill, "1 falha");
        assert_eq!(err.pill_text(), "Orquestração · falha");
    }

    #[core::prelude::v1::test]
    fn link_prefers_child_thread_only_when_it_is_real_and_falls_back_to_parent() {
        let sub = mk_sub("1", "working", "sub_1");
        let with_child = OrchSnapshot::build(
            None,
            None,
            std::slice::from_ref(&sub),
            vec!["thr_parent".into(), "sub_1".into()],
        );
        assert_eq!(
            with_child.link_for_subagent(&sub).map(|(id, _)| id),
            Some("sub_1".into())
        );

        let only_parent = OrchSnapshot::build(
            None,
            None,
            std::slice::from_ref(&sub),
            vec!["thr_parent".into()],
        );
        assert_eq!(
            only_parent.link_for_subagent(&sub).map(|(id, _)| id),
            Some("thr_parent".into())
        );

        let none = OrchSnapshot::build(None, None, std::slice::from_ref(&sub), vec![]);
        assert_eq!(none.link_for_subagent(&sub), None);
    }
}
