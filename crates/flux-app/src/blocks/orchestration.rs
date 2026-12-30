//! Visualização premium da orquestração na sidebar direita (mockup v24).
//! - Palco unificado (`stage_w = 304px`, cabe dentro do mínimo `320px` da sidebar).
//! - `OrchCanvasView` fica DENTRO do mesmo container rolável dos nós e é dirigido pelo timer
//!   coordenado único do `Shell` (~20 FPS, somente quando `Working` e sem pausa/modal/reduced motion).
//! - Arestas multi-linha (3+ subagentes) desviam pelas canaletas laterais sem cruzar nós.
//! - Todos os controles interativos têm `FocusHandle`, `tab_index(0)`, anel de foco e `Enter`/`Space`.

use std::{
    collections::HashMap,
    time::{SystemTime, UNIX_EPOCH},
};

use flux_protocol::{AgentState, OrchestratorSpec, SubagentInfo, SubagentStatus, Thread};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    blocks::{
        chat::provider_icon,
        mascot::{MascotMood, MascotView, cached_mascot},
    },
    components::icon,
    shell::{Shell, right_panel::RightPanelMode},
    theme::{MONO_FONT, Theme},
};

pub const STAGE_W: f32 = 304.0;
pub const PLAN_Y: f32 = 40.0;
pub const PLAN_W: f32 = 188.0;
pub const PLAN_H: f32 = 48.0;
pub const SUB_R: f32 = 23.0;
pub const SUB_LABEL_CLEAR: f32 = 46.0;
pub const SUB_COL_W: f32 = 104.0;
pub const FIRST_ROW_Y: f32 = 144.0;
pub const ROW_GAP: f32 = 104.0;
pub const SYNTH_W: f32 = 156.0;
pub const SYNTH_H: f32 = 44.0;
/// Barramentos externos verticais fixos e separados para arestas `plan` (externo) e `synth` (interno).
/// Ficam sempre fora da caixa de rótulo dos nós (`[42.24, 261.76]` em `STAGE_W = 304`), mesmo em 9+/11+/30+.
pub const PLAN_GUTTER_BASE_X: f32 = 12.0;
pub const SYNTH_GUTTER_BASE_X: f32 = 28.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrchPhase {
    Idle,
    Running,
    Done,
    Cancelled,
    Error,
}

impl OrchPhase {
    pub fn mascot_mood(self) -> MascotMood {
        match self {
            Self::Idle | Self::Cancelled => MascotMood::Idle,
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
    } else if list.iter().any(|s| s.status == SubagentStatus::Failed) {
        OrchPhase::Error
    } else if list.iter().any(|s| s.status == SubagentStatus::Cancelled) {
        OrchPhase::Cancelled
    } else {
        OrchPhase::Done
    }
}

/// Cor semântica do conector horizontal considerando **ambos** os nós (esquerdo e direito).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectorTone {
    Failed,
    Handoff,
    Active,
    Done,
    Neutral,
}

pub fn connector_tone(left: SubagentStatus, right: SubagentStatus) -> ConnectorTone {
    if left == SubagentStatus::Failed || right == SubagentStatus::Failed {
        ConnectorTone::Failed
    } else if left == SubagentStatus::Completed && right == SubagentStatus::Working {
        ConnectorTone::Handoff
    } else if left == SubagentStatus::Working || right == SubagentStatus::Working {
        ConnectorTone::Active
    } else if left == SubagentStatus::Completed && right == SubagentStatus::Completed {
        ConnectorTone::Done
    } else {
        ConnectorTone::Neutral
    }
}

/// Geometria compartilhada entre `OrchCanvasView` e os nós do palco.
#[derive(Debug, Clone, PartialEq)]
pub struct OrchLayout {
    pub stage_w: f32,
    pub stage_h: f32,
    pub plan_y: f32,
    pub rows: usize,
    pub node_coords: Vec<(f32, f32)>,
    pub synth_y: Option<f32>,
}

impl OrchLayout {
    pub fn for_count(sub_count: usize) -> Self {
        let rows = if sub_count == 0 {
            0
        } else {
            sub_count.div_ceil(2)
        };
        let mut node_coords = Vec::with_capacity(sub_count);
        for idx in 0..sub_count {
            let r = idx / 2;
            let items_in_row = if r == rows - 1 && sub_count % 2 == 1 {
                1
            } else {
                2
            };
            let x = if items_in_row == 1 {
                STAGE_W * 0.5
            } else if idx % 2 == 0 {
                STAGE_W * 0.31
            } else {
                STAGE_W * 0.69
            };
            node_coords.push((x, FIRST_ROW_Y + r as f32 * ROW_GAP));
        }
        let (synth_y, stage_h) = if sub_count == 0 {
            (None, 126.0)
        } else {
            let sy = FIRST_ROW_Y + (rows - 1) as f32 * ROW_GAP + 116.0;
            (Some(sy), sy + SYNTH_H * 0.5 + 16.0)
        };
        Self {
            stage_w: STAGE_W,
            stage_h,
            plan_y: PLAN_Y,
            rows,
            node_coords,
            synth_y,
        }
    }

    pub fn plan_gutter_x(&self, idx: usize) -> f32 {
        let (nx, _) = self.node_coords[idx];
        if nx <= self.stage_w * 0.5 {
            PLAN_GUTTER_BASE_X
        } else {
            self.stage_w - PLAN_GUTTER_BASE_X
        }
    }

    pub fn synth_gutter_x(&self, idx: usize) -> f32 {
        let (nx, _) = self.node_coords[idx];
        if nx <= self.stage_w * 0.5 {
            SYNTH_GUTTER_BASE_X
        } else {
            self.stage_w - SYNTH_GUTTER_BASE_X
        }
    }

    /// Calcula a polilinha de entrada (Planejador → subagente) pelo barramento externo `plan` em linhas >= 1.
    pub fn plan_edge_points(&self, idx: usize) -> Vec<(f32, f32)> {
        let (nx, ny) = self.node_coords[idx];
        let row = idx / 2;
        let mid_x = self.stage_w * 0.5;
        let plan_bottom = self.plan_y + PLAN_H * 0.5;
        if row == 0 {
            vec![
                (mid_x, plan_bottom),
                (mid_x, plan_bottom + 28.0),
                (nx, ny - 54.0),
                (nx, ny - SUB_R),
            ]
        } else {
            let gutter_x = self.plan_gutter_x(idx);
            let start_x = if nx <= mid_x {
                mid_x - PLAN_W * 0.5
            } else {
                mid_x + PLAN_W * 0.5
            };
            let attach_x = if nx <= mid_x { nx - SUB_R } else { nx + SUB_R };
            let start_y = self.plan_y;
            let attach_y = ny - 10.0;
            vec![
                (start_x, start_y),
                (gutter_x, start_y),
                (gutter_x, attach_y),
                (attach_x, attach_y),
            ]
        }
    }

    /// Calcula a polilinha de saída (subagente → Síntese) pelo barramento interno `synth` quando não é a última linha.
    pub fn synth_edge_points(&self, idx: usize) -> Option<Vec<(f32, f32)>> {
        let synth_y = self.synth_y?;
        let (nx, ny) = self.node_coords[idx];
        let row = idx / 2;
        let mid_x = self.stage_w * 0.5;
        let synth_top = synth_y - SYNTH_H * 0.5;
        if row + 1 == self.rows {
            Some(vec![
                (nx, ny + SUB_LABEL_CLEAR + 12.0),
                (nx, synth_top - 18.0),
                (mid_x, synth_top - 26.0),
                (mid_x, synth_top),
            ])
        } else {
            let gutter_x = self.synth_gutter_x(idx);
            let start_x = if nx <= mid_x { nx - SUB_R } else { nx + SUB_R };
            let end_x = if nx <= mid_x {
                mid_x - SYNTH_W * 0.5
            } else {
                mid_x + SYNTH_W * 0.5
            };
            let start_y = ny + 10.0;
            let end_y = synth_y;
            Some(vec![
                (start_x, start_y),
                (gutter_x, start_y),
                (gutter_x, end_y),
                (end_x, end_y),
            ])
        }
    }
}

/// Handles de foco reais para navegação por `Tab` / `Shift+Tab` / `Enter` / `Space`.
pub(crate) struct OrchFocus {
    pub(crate) pill: FocusHandle,
    pub(crate) planner: FocusHandle,
    pub(crate) cancel: FocusHandle,
    pub(crate) dismiss: FocusHandle,
    pub(crate) files: FocusHandle,
    pub(crate) others: HashMap<String, FocusHandle>,
    pub(crate) subagents: HashMap<String, FocusHandle>,
    pub(crate) subagent_cancels: HashMap<String, FocusHandle>,
}

impl OrchFocus {
    pub(crate) fn new(cx: &mut App) -> Self {
        Self {
            pill: cx.focus_handle().tab_stop(true),
            planner: cx.focus_handle().tab_stop(true),
            cancel: cx.focus_handle().tab_stop(true),
            dismiss: cx.focus_handle().tab_stop(true),
            files: cx.focus_handle().tab_stop(true),
            others: HashMap::new(),
            subagents: HashMap::new(),
            subagent_cancels: HashMap::new(),
        }
    }

    /// Sincroniza handles dinâmicos; retorna `true` se algum handle focado foi removido (para recuperar foco antes do drop).
    pub(crate) fn sync_handles(
        &mut self,
        snap: &OrchSnapshot,
        window: &Window,
        cx: &mut App,
    ) -> bool {
        let mut dropped_focused = false;
        self.others.retain(|id, fh| {
            let keep = snap.others.iter().any(|o| &o.thread_id == id);
            if !keep && fh.is_focused(window) {
                dropped_focused = true;
            }
            keep
        });
        for other in &snap.others {
            self.others
                .entry(other.thread_id.clone())
                .or_insert_with(|| cx.focus_handle().tab_stop(true));
        }
        self.subagents.retain(|id, fh| {
            let keep = snap.subagents.iter().any(|s| &s.task_id == id);
            if !keep && fh.is_focused(window) {
                dropped_focused = true;
            }
            keep
        });
        for sub in &snap.subagents {
            self.subagents
                .entry(sub.task_id.clone())
                .or_insert_with(|| cx.focus_handle().tab_stop(true));
        }
        self.subagent_cancels.retain(|id, fh| {
            let keep = snap
                .subagents
                .iter()
                .any(|s| &s.task_id == id && s.status == SubagentStatus::Working);
            if !keep && fh.is_focused(window) {
                dropped_focused = true;
            }
            keep
        });
        for sub in snap
            .subagents
            .iter()
            .filter(|s| s.status == SubagentStatus::Working)
        {
            self.subagent_cancels
                .entry(sub.task_id.clone())
                .or_insert_with(|| cx.focus_handle().tab_stop(true));
        }
        dropped_focused
    }

    pub(crate) fn is_panel_focused(&self, window: &Window) -> bool {
        self.planner.is_focused(window)
            || self.cancel.is_focused(window)
            || self.dismiss.is_focused(window)
            || self.files.is_focused(window)
            || self.others.values().any(|h| h.is_focused(window))
            || self.subagents.values().any(|h| h.is_focused(window))
            || self.subagent_cancels.values().any(|h| h.is_focused(window))
    }

    pub(crate) fn is_any_focused(&self, window: &Window) -> bool {
        self.pill.is_focused(window) || self.is_panel_focused(window)
    }

    pub(crate) fn has_stale_panel_focus(&self, window: &Window, snap: &OrchSnapshot) -> bool {
        (self.cancel.is_focused(window) && snap.working_task_ids().is_empty())
            || (self.dismiss.is_focused(window) && !snap.can_dismiss())
            || (self.planner.is_focused(window) && snap.planner_thread_id.is_none())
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

fn count_status(list: &[SubagentInfo], status: SubagentStatus) -> usize {
    list.iter().filter(|s| s.status == status).count()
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

/// Resumo de outro painel/thread com orquestração ativa, em atenção ou em erro (multipane).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtherOrchSummary {
    pub thread_id: String,
    pub label: String,
    pub phase: OrchPhase,
    pub tone: OrchDotTone,
}

/// Estado real do nó `Síntese`, considerando subagentes **e** o estado atual da thread pai.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SynthState {
    Waiting,
    Synthesizing,
    WaitingUser,
    Ready,
    Cancelled,
    Error,
}

/// Tom semântico unificado do ponto indicador (switcher `Orch` e pílula de reabertura).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrchDotTone {
    None,
    Active,
    Attention,
    Done,
    Error,
}

/// Snapshot puro do estado real da orquestração para a conversa em foco.
#[derive(Debug, Clone)]
pub struct OrchSnapshot {
    pub phase: OrchPhase,
    pub synth_state: SynthState,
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
    pub others: Vec<OtherOrchSummary>,
}

impl OrchSnapshot {
    #[cfg(test)]
    pub fn build(
        thread: Option<&Thread>,
        spec: Option<&OrchestratorSpec>,
        subagents: &[SubagentInfo],
        openable_threads: Vec<String>,
        others: Vec<OtherOrchSummary>,
    ) -> Self {
        Self::build_with_attention(thread, false, spec, subagents, openable_threads, others)
    }

    pub fn build_with_attention(
        thread: Option<&Thread>,
        parent_has_pending_approval: bool,
        spec: Option<&OrchestratorSpec>,
        subagents: &[SubagentInfo],
        openable_threads: Vec<String>,
        others: Vec<OtherOrchSummary>,
    ) -> Self {
        let phase = orch_phase(subagents);
        let done = count_status(subagents, SubagentStatus::Completed);
        let failed = count_status(subagents, SubagentStatus::Failed);
        let cancelled = count_status(subagents, SubagentStatus::Cancelled);
        let total = subagents.len();
        let parent_state = thread.map(|t| t.state);

        let synth_state = if subagents.is_empty() {
            SynthState::Waiting
        } else if phase == OrchPhase::Error || parent_state == Some(AgentState::Error) {
            SynthState::Error
        } else if parent_has_pending_approval
            || matches!(
                parent_state,
                Some(AgentState::WaitingApproval | AgentState::WaitingInput)
            )
        {
            SynthState::WaitingUser
        } else if phase == OrchPhase::Running {
            SynthState::Waiting
        } else if phase == OrchPhase::Cancelled {
            SynthState::Cancelled
        } else if phase == OrchPhase::Done && parent_state == Some(AgentState::Working) {
            SynthState::Synthesizing
        } else {
            SynthState::Ready
        };

        let title = spec
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "Orquestração".into());
        let pill = match phase {
            OrchPhase::Idle => "0".into(),
            OrchPhase::Running | OrchPhase::Done => format!("{done}/{total}"),
            OrchPhase::Cancelled => {
                if cancelled == 1 {
                    "1 cancelado".into()
                } else {
                    format!("{cancelled} cancelados")
                }
            }
            OrchPhase::Error => {
                if failed == 1 {
                    "1 falha".into()
                } else {
                    format!("{failed} falhas")
                }
            }
        };
        let subtitle = match synth_state {
            SynthState::Error if failed > 0 => "Falha · revisar".into(),
            SynthState::Error => "Erro no planejador · revisar".into(),
            SynthState::Synthesizing => "Sintetizando · aguardando resposta".into(),
            SynthState::WaitingUser => "Aguardando você".into(),
            SynthState::Ready => format!("Concluída · {}", total_elapsed(subagents)),
            SynthState::Cancelled => "Cancelada · revisar".into(),
            SynthState::Waiting if phase == OrchPhase::Running => {
                "Executando · fechar não para os agentes".into()
            }
            SynthState::Waiting => "Ociosa · aguardando delegação".into(),
        };

        let ticker = if let Some(active) = subagents
            .iter()
            .find(|s| s.status == SubagentStatus::Working)
        {
            format!("{} · {}", short_role(active), subagent_status_line(active))
        } else if let Some(err) = subagents
            .iter()
            .find(|s| s.status == SubagentStatus::Failed)
        {
            format!("{} · {}", short_role(err), subagent_status_line(err))
        } else if let Some(canc) = subagents
            .iter()
            .find(|s| s.status == SubagentStatus::Cancelled)
        {
            format!("{} · Cancelado", short_role(canc))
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
            Some(AgentState::Working) if !subagents.is_empty() => {
                ("orquestrando".into(), true, false)
            }
            Some(AgentState::Working) => ("trabalhando".into(), false, false),
            Some(AgentState::WaitingApproval | AgentState::WaitingInput) => {
                ("aguardando você".into(), false, false)
            }
            Some(AgentState::Done) | Some(AgentState::Idle) if !subagents.is_empty() => {
                ("plano pronto".into(), true, false)
            }
            _ => ("aguardando".into(), false, false),
        };

        Self {
            phase,
            synth_state,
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
            others,
        }
    }

    pub fn link_for_subagent(&self, info: &SubagentInfo) -> Option<(String, &'static str)> {
        // A conversa do filho existe no daemon; basta a origem (ou ela própria) ser conhecida.
        self.openable_threads
            .iter()
            .any(|id| id == &info.child_thread_id || id == &info.parent_thread_id)
            .then(|| {
                (
                    info.child_thread_id.clone(),
                    "Clique para abrir a conversa do subagente",
                )
            })
    }

    pub fn mascot_mood(&self) -> MascotMood {
        match self.synth_state {
            SynthState::Error => MascotMood::Error,
            SynthState::WaitingUser => MascotMood::Attention,
            SynthState::Synthesizing => MascotMood::Thinking,
            SynthState::Ready => MascotMood::Done,
            SynthState::Cancelled => MascotMood::Idle,
            SynthState::Waiting => self.phase.mascot_mood(),
        }
    }

    pub fn can_dismiss(&self) -> bool {
        matches!(
            self.phase,
            OrchPhase::Done | OrchPhase::Error | OrchPhase::Cancelled
        ) && !matches!(
            self.synth_state,
            SynthState::Synthesizing | SynthState::WaitingUser
        )
    }

    pub fn dot_tone(&self) -> OrchDotTone {
        match self.synth_state {
            SynthState::Error => OrchDotTone::Error,
            SynthState::WaitingUser => OrchDotTone::Attention,
            SynthState::Synthesizing => OrchDotTone::Active,
            SynthState::Ready => OrchDotTone::Done,
            SynthState::Cancelled => OrchDotTone::None,
            SynthState::Waiting => match self.phase {
                OrchPhase::Running => OrchDotTone::Active,
                OrchPhase::Error => OrchDotTone::Error,
                OrchPhase::Done => OrchDotTone::Done,
                OrchPhase::Idle | OrchPhase::Cancelled => OrchDotTone::None,
            },
        }
    }

    pub fn effective_dot_tone(&self) -> OrchDotTone {
        let rank = |t: OrchDotTone| match t {
            OrchDotTone::Error => 4,
            OrchDotTone::Attention => 3,
            OrchDotTone::Active => 2,
            OrchDotTone::Done => 1,
            OrchDotTone::None => 0,
        };
        let mut best = self.dot_tone();
        for o in &self.others {
            if rank(o.tone) > rank(best) {
                best = o.tone;
            }
        }
        best
    }

    pub fn pill_text(&self) -> String {
        let base = match self.synth_state {
            SynthState::Error => "Orquestração · falha".into(),
            SynthState::WaitingUser => "Orquestração · aguardando".into(),
            SynthState::Synthesizing => "Orquestração · sintetizando".into(),
            SynthState::Cancelled => "Orquestração · cancelado".into(),
            SynthState::Ready => format!("Orquestração · {}", self.pill),
            SynthState::Waiting => match self.phase {
                OrchPhase::Idle => "Orquestração".into(),
                OrchPhase::Running | OrchPhase::Done => format!("Orquestração · {}", self.pill),
                OrchPhase::Cancelled => "Orquestração · cancelado".into(),
                OrchPhase::Error => "Orquestração · falha".into(),
            },
        };
        if self.others.is_empty() {
            base
        } else if self.phase == OrchPhase::Idle && self.synth_state == SynthState::Waiting {
            let n = self.others.len();
            if n == 1 {
                "Orquestração · +1 painel".into()
            } else {
                format!("Orquestração · +{n} painéis")
            }
        } else {
            format!("{base} · +{}", self.others.len())
        }
    }

    pub fn working_task_ids(&self) -> Vec<String> {
        self.subagents
            .iter()
            .filter(|s| s.status == SubagentStatus::Working)
            .map(|s| s.task_id.clone())
            .collect()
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

fn cubic_pt(p0: (f32, f32), c1: (f32, f32), c2: (f32, f32), p3: (f32, f32), t: f32) -> (f32, f32) {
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

fn build_edge_path(
    pts: &[(f32, f32)],
    ox: f32,
    oy: f32,
    orthogonal: bool,
    mut b: PathBuilder,
) -> Option<Path> {
    if orthogonal {
        if pts.len() < 2 {
            return None;
        }
    } else if pts.len() < 4 {
        return None;
    }
    b.move_to(point(px(ox + pts[0].0), px(oy + pts[0].1)));
    if orthogonal {
        for p in &pts[1..] {
            b.line_to(point(px(ox + p.0), px(oy + p.1)));
        }
    } else {
        b.cubic_bezier_to(
            point(px(ox + pts[3].0), px(oy + pts[3].1)),
            point(px(ox + pts[1].0), px(oy + pts[1].1)),
            point(px(ox + pts[2].0), px(oy + pts[2].1)),
        );
    }
    b.build().ok()
}

fn sample_edge(pts: &[(f32, f32)], orthogonal: bool, t: f32) -> (f32, f32) {
    if !orthogonal {
        return cubic_pt(pts[0], pts[1], pts[2], pts[3], t);
    }
    let mut lengths = Vec::with_capacity(pts.len() - 1);
    let mut total = 0.0_f32;
    for w in pts.windows(2) {
        let l = (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
        lengths.push(l);
        total += l;
    }
    if total <= f32::EPSILON {
        return pts[0];
    }
    let mut dist = t.clamp(0.0, 1.0) * total;
    for (i, l) in lengths.into_iter().enumerate() {
        if dist <= l || i == pts.len() - 2 {
            let k = if l > f32::EPSILON {
                (dist / l).clamp(0.0, 1.0)
            } else {
                0.0
            };
            return (
                pts[i].0 + (pts[i + 1].0 - pts[i].0) * k,
                pts[i].1 + (pts[i + 1].1 - pts[i].1) * k,
            );
        }
        dist -= l;
    }
    *pts.last().unwrap()
}

#[allow(clippy::too_many_arguments)]
fn paint_edge_flow(
    window: &mut Window,
    ox: f32,
    oy: f32,
    pts: &[(f32, f32)],
    orthogonal: bool,
    status: SubagentStatus,
    t_secs: f32,
    animate: bool,
    theme: Theme,
) {
    if let Some(path) = build_edge_path(pts, ox, oy, orthogonal, PathBuilder::stroke(px(1.5))) {
        window.paint_path(path, rgb(theme.line));
    }

    match status {
        SubagentStatus::Completed => {
            if let Some(path) =
                build_edge_path(pts, ox, oy, orthogonal, PathBuilder::stroke(px(2.0)))
            {
                window.paint_path(path, rgba((theme.ok << 8) | 0xa8));
            }
        }
        SubagentStatus::Failed => {
            if let Some(path) = build_edge_path(
                pts,
                ox,
                oy,
                orthogonal,
                PathBuilder::stroke(px(1.8)).dash_array(&[px(4.), px(4.)]),
            ) {
                window.paint_path(path, rgba((theme.bad << 8) | 0xd8));
            }
        }
        SubagentStatus::Working => {
            if let Some(path) =
                build_edge_path(pts, ox, oy, orthogonal, PathBuilder::stroke(px(2.0)))
            {
                window.paint_path(path, rgba((theme.acc << 8) | 0x60));
            }
            let phase = if animate {
                (t_secs / 1.15).fract()
            } else {
                0.45
            };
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
                    let (x, y) = sample_edge(pts, orthogonal, s);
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
        SubagentStatus::Cancelled => {
            if let Some(path) = build_edge_path(
                pts,
                ox,
                oy,
                orthogonal,
                PathBuilder::stroke(px(1.5)).dash_array(&[px(3.), px(4.)]),
            ) {
                window.paint_path(path, rgba((theme.mut_ << 8) | 0x99));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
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

/// Entidade em cache do canvas de arestas/arcos: montada DENTRO do mesmo `div` do palco rolável
/// e dirigida pelo timer coordenado único do `Shell`.
pub struct OrchCanvasView {
    layout: OrchLayout,
    statuses: Vec<SubagentStatus>,
    theme: Theme,
    animate: bool,
    phase_secs: f32,
    pub(crate) tick_count: u64,
}

impl OrchCanvasView {
    pub fn new(theme: Theme) -> Self {
        Self {
            layout: OrchLayout::for_count(0),
            statuses: Vec::new(),
            theme,
            animate: false,
            phase_secs: 0.0,
            tick_count: 0,
        }
    }

    #[cfg(test)]
    pub fn is_animating(&self) -> bool {
        self.animate
    }

    pub fn sync(
        &mut self,
        layout: OrchLayout,
        statuses: Vec<SubagentStatus>,
        animate: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) {
        let any_working = statuses.contains(&SubagentStatus::Working);
        let should_run = animate && any_working;
        let changed = self.layout != layout
            || self.statuses != statuses
            || self.theme != theme
            || self.animate != should_run;
        let stopped = self.animate && !should_run;
        self.layout = layout;
        self.statuses = statuses;
        self.theme = theme;
        self.animate = should_run;
        if stopped {
            self.phase_secs = 0.0;
        }
        if changed {
            cx.notify();
        }
    }

    pub fn tick(&mut self, elapsed_secs: f32, cx: &mut Context<Self>) {
        if !self.animate {
            return;
        }
        self.phase_secs = elapsed_secs;
        self.tick_count = self.tick_count.wrapping_add(1);
        cx.notify();
    }

    pub fn pause(&mut self, cx: &mut Context<Self>) {
        if self.animate {
            self.animate = false;
            self.phase_secs = 0.0;
            cx.notify();
        }
    }
}

/// Agrega o estado visual de um tronco de barramento compartilhado (sem apagar erro nem pulso).
/// Retorna `(cor_base, tracejado_falha, pulso_ativo)`.
pub fn bus_segment_style(statuses: &[SubagentStatus]) -> (SubagentStatus, bool, bool) {
    let has_working = statuses.contains(&SubagentStatus::Working);
    let has_failed = statuses.contains(&SubagentStatus::Failed);
    let has_done = statuses.contains(&SubagentStatus::Completed);
    let base = if has_failed {
        SubagentStatus::Failed
    } else if has_working {
        SubagentStatus::Working
    } else if has_done {
        SubagentStatus::Completed
    } else {
        SubagentStatus::Cancelled
    };
    (base, has_failed, has_working)
}

#[allow(clippy::too_many_arguments)]
fn paint_bus_trunk(
    window: &mut Window,
    ox: f32,
    oy: f32,
    pts: &[(f32, f32)],
    statuses: &[SubagentStatus],
    t_secs: f32,
    animate: bool,
    theme: Theme,
) {
    if statuses.is_empty() {
        return;
    }
    let (base, has_failed, has_working) = bus_segment_style(statuses);
    paint_edge_flow(window, ox, oy, pts, true, base, t_secs, animate, theme);
    // Se houver falha E execução simultaneamente, mantém o pulso ativo sobre o tronco tracejado vermelho.
    if has_failed && has_working {
        let phase = if animate {
            (t_secs / 1.15).fract()
        } else {
            0.45
        };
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
                let (x, y) = sample_edge(pts, true, s);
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
}

impl Render for OrchCanvasView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let layout = self.layout.clone();
        let statuses = self.statuses.clone();
        let theme = self.theme;
        let animate = self.animate;
        let t = if animate { self.phase_secs } else { 0.0 };

        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);

                let mid_x = layout.stage_w * 0.5;
                // 1) Desenha cada tronco de barramento compartilhado UMA única vez com prioridade agregada.
                for side_left in [true, false] {
                    let plan_members: Vec<(usize, f32)> = layout
                        .node_coords
                        .iter()
                        .enumerate()
                        .filter(|(idx, (nx, _))| idx / 2 > 0 && (*nx <= mid_x) == side_left)
                        .map(|(idx, (_, ny))| (idx, ny - 10.0))
                        .collect();
                    if !plan_members.is_empty() {
                        let trunk_x = if side_left {
                            PLAN_GUTTER_BASE_X
                        } else {
                            layout.stage_w - PLAN_GUTTER_BASE_X
                        };
                        let start_x = if side_left {
                            mid_x - PLAN_W * 0.5
                        } else {
                            mid_x + PLAN_W * 0.5
                        };
                        let max_y = plan_members
                            .iter()
                            .map(|(_, y)| *y)
                            .fold(layout.plan_y, f32::max);
                        let p_statuses: Vec<SubagentStatus> =
                            plan_members.iter().map(|(i, _)| statuses[*i]).collect();
                        let trunk_pts = [
                            (start_x, layout.plan_y),
                            (trunk_x, layout.plan_y),
                            (trunk_x, max_y),
                        ];
                        paint_bus_trunk(window, ox, oy, &trunk_pts, &p_statuses, t, animate, theme);
                    }
                    if let Some(synth_y) = layout.synth_y {
                        let synth_members: Vec<(usize, f32)> = layout
                            .node_coords
                            .iter()
                            .enumerate()
                            .filter(|(idx, (nx, _))| {
                                idx / 2 + 1 < layout.rows && (*nx <= mid_x) == side_left
                            })
                            .map(|(idx, (_, ny))| (idx, ny + 10.0))
                            .collect();
                        if !synth_members.is_empty() {
                            let trunk_x = if side_left {
                                SYNTH_GUTTER_BASE_X
                            } else {
                                layout.stage_w - SYNTH_GUTTER_BASE_X
                            };
                            let end_x = if side_left {
                                mid_x - SYNTH_W * 0.5
                            } else {
                                mid_x + SYNTH_W * 0.5
                            };
                            let min_y = synth_members
                                .iter()
                                .map(|(_, y)| *y)
                                .fold(synth_y, f32::min);
                            let s_statuses: Vec<SubagentStatus> =
                                synth_members.iter().map(|(i, _)| statuses[*i]).collect();
                            let trunk_pts =
                                [(trunk_x, min_y), (trunk_x, synth_y), (end_x, synth_y)];
                            paint_bus_trunk(
                                window,
                                ox,
                                oy,
                                &trunk_pts,
                                &s_statuses,
                                t,
                                animate,
                                theme,
                            );
                        }
                    }
                }

                // 2) Desenha arestas diretas (linha 0 / última linha) e ramais horizontais individuais por nó.
                for (idx, &(nx, ny)) in layout.node_coords.iter().enumerate() {
                    let st = statuses[idx];
                    let row = idx / 2;
                    let plan_pts = layout.plan_edge_points(idx);
                    if row == 0 {
                        paint_edge_flow(window, ox, oy, &plan_pts, false, st, t, animate, theme);
                    } else if plan_pts.len() >= 2 {
                        let stub = &plan_pts[plan_pts.len() - 2..];
                        paint_edge_flow(window, ox, oy, stub, true, st, t, animate, theme);
                    }
                    if let Some(synth_pts) = layout.synth_edge_points(idx) {
                        if row + 1 == layout.rows {
                            paint_edge_flow(
                                window, ox, oy, &synth_pts, false, st, t, animate, theme,
                            );
                        } else if synth_pts.len() >= 2 {
                            let stub = &synth_pts[..2];
                            paint_edge_flow(window, ox, oy, stub, true, st, t, animate, theme);
                        }
                    }
                    // Conector horizontal considerando ambos os nós (esquerdo e direito).
                    if idx % 2 == 1 && (layout.node_coords[idx - 1].1 - ny).abs() < 1.0 {
                        let prev_x = layout.node_coords[idx - 1].0;
                        let tone = connector_tone(statuses[idx - 1], st);
                        let (col, dashed): (Hsla, bool) = match tone {
                            ConnectorTone::Failed => (rgba((theme.bad << 8) | 0xc8).into(), true),
                            ConnectorTone::Handoff => {
                                (rgba((theme.skill << 8) | 0xc8).into(), false)
                            }
                            ConnectorTone::Active => (rgba((theme.acc << 8) | 0xb8).into(), false),
                            ConnectorTone::Done => (rgba((theme.ok << 8) | 0x99).into(), false),
                            ConnectorTone::Neutral => (rgb(theme.line).into(), false),
                        };
                        let mut hb = if dashed {
                            PathBuilder::stroke(px(1.5)).dash_array(&[px(3.), px(3.)])
                        } else {
                            PathBuilder::stroke(px(1.5))
                        };
                        hb.move_to(point(px(ox + prev_x + SUB_R + 4.0), px(oy + ny)));
                        hb.line_to(point(px(ox + nx - SUB_R - 4.0), px(oy + ny)));
                        if let Ok(path) = hb.build() {
                            window.paint_path(path, col);
                        }
                    }
                    if st == SubagentStatus::Working {
                        let cx_ = ox + nx;
                        let cy_ = oy + ny;
                        let halo_p = if animate { (t / 2.2).fract() } else { 0.35 };
                        let halo_r = SUB_R + 2.0 + halo_p * 9.0;
                        let halo_a = ((1.0 - halo_p) * 0.55 * 255.0) as u32;
                        paint_arc(
                            window,
                            cx_,
                            cy_,
                            halo_r,
                            0.0,
                            360.0,
                            1.2,
                            rgba((theme.acc << 8) | halo_a).into(),
                        );
                        let outer_rot = if animate { t * 150.0 } else { -30.0 };
                        let inner_rot = if animate { -t * 100.0 } else { 40.0 };
                        paint_arc(
                            window,
                            cx_,
                            cy_,
                            SUB_R + 7.0,
                            outer_rot,
                            120.0,
                            1.7,
                            rgb(theme.acc).into(),
                        );
                        paint_arc(
                            window,
                            cx_,
                            cy_,
                            SUB_R + 3.0,
                            inner_rot,
                            75.0,
                            1.2,
                            rgba((theme.skill << 8) | 0xc0).into(),
                        );
                    }
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full()
    }
}

/// Pílula discreta na barra de abas para reabrir a visualização de Orquestração sem parar agentes.
pub(crate) fn orch_reopen_pill(
    snap: &OrchSnapshot,
    focus: &FocusHandle,
    window: &Window,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let eff_tone = snap.effective_dot_tone();
    let dot_color = match eff_tone {
        OrchDotTone::None => theme.mut_,
        OrchDotTone::Active => theme.acc,
        OrchDotTone::Attention => theme.warn,
        OrchDotTone::Done => theme.ok,
        OrchDotTone::Error => theme.bad,
    };
    let focused = focus.is_focused(window);
    let border_color: Hsla = if focused {
        rgb(theme.acc).into()
    } else if eff_tone == OrchDotTone::Active {
        rgba((theme.acc << 8) | 0x73).into()
    } else if eff_tone == OrchDotTone::Attention {
        rgba((theme.warn << 8) | 0x73).into()
    } else if eff_tone == OrchDotTone::Error {
        rgba((theme.bad << 8) | 0x73).into()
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
        .track_focus(focus)
        .tab_index(0)
        .hover(|h| h.bg(rgb(theme.hover)).border_color(rgb(theme.focus)))
        .tooltip(|window, cx| {
            Tooltip::new("Reabrir visualização de orquestração (agentes continuam ativos)")
                .build(window, cx)
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                this.open_orch_panel(window, cx);
                cx.stop_propagation();
            }
        }))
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
    projects: &[flux_protocol::Project],
    focus: &OrchFocus,
    mascot: &Entity<MascotView>,
    orch_canvas: &Entity<OrchCanvasView>,
    reduced_motion: bool,
    window_active: bool,
    window_visible: bool,
    modal_open: bool,
    window: &Window,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let layout = OrchLayout::for_count(snap.subagents.len());
    let sub_count = snap.subagents.len();

    let planner_color = if snap.planner_error {
        theme.bad
    } else if snap.planner_done {
        theme.ok
    } else {
        theme.mut_
    };
    let planner_focused = focus.planner.is_focused(window);
    let planner_border: Hsla = if planner_focused {
        rgb(theme.acc).into()
    } else if snap.planner_error {
        rgb(theme.bad).into()
    } else if snap.planner_done {
        rgba((theme.ok << 8) | 0xa6).into()
    } else {
        rgb(theme.line).into()
    };

    let dot_grid = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let dot_col = if theme.dark {
                rgba(0xdfe3ea1a)
            } else {
                rgba(0x141a2414)
            };
            let bw = f32::from(bounds.size.width);
            let bh = f32::from(bounds.size.height);
            let ox = f32::from(bounds.origin.x);
            let oy = f32::from(bounds.origin.y);
            let step = 20.0_f32;
            let mut y = 10.0;
            while y < bh - 6.0 {
                let mut x = 10.0;
                while x < bw - 6.0 {
                    window.paint_quad(fill(
                        Bounds {
                            origin: point(px(ox + x), px(oy + y)),
                            size: size(px(1.5), px(1.5)),
                        },
                        dot_col,
                    ));
                    x += step;
                }
                y += step;
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full();

    // Nó Planejador
    let plan_tid = snap.planner_thread_id.clone();
    let plan_clickable = plan_tid.is_some();
    let planner_node = div()
        .id("orch-node-planner")
        .debug_selector(|| "orch-node-planner".to_owned())
        .absolute()
        .left(px((layout.stage_w - PLAN_W) * 0.5))
        .top(px(layout.plan_y - PLAN_H * 0.5))
        .w(px(PLAN_W))
        .h(px(PLAN_H))
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(9.))
        .rounded(px(14.))
        .bg(rgb(theme.raise))
        .border_1()
        .border_color(planner_border)
        .when(plan_clickable, |d| {
            let tid = plan_tid.unwrap();
            let tid_key = tid.clone();
            d.cursor_pointer()
                .track_focus(&focus.planner)
                .tab_index(0)
                .hover(|h| h.border_color(rgb(theme.focus)))
                .tooltip(|window, cx| {
                    Tooltip::new("Clique para abrir conversa vinculada").build(window, cx)
                })
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        this.open_linked_thread(&tid_key, false, window, cx);
                        cx.stop_propagation();
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_linked_thread(&tid, false, window, cx);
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
        let (nx, ny) = layout.node_coords[idx];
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
        let mut tip = subagent_tooltip(info, link.as_ref().map(|(_, h)| *h));
        if let Some(project_id) = info.project_id.as_deref()
            && let Some(project) = projects.iter().find(|p| p.id == project_id)
        {
            tip.push_str(&format!(
                "\n#{} · {}\n{}",
                project.name, project.id, project.root_path
            ));
        }
        let role = short_role(info).to_owned();
        let task_id = info.task_id.clone();
        let cancel_id = task_id.clone();
        let is_working = info.status == SubagentStatus::Working;
        let grp = SharedString::from(format!("orch-sub-grp-{task_id}"));
        let sub_fh = focus.subagents.get(&task_id).cloned();
        let cancel_fh = focus.subagent_cancels.get(&task_id).cloned();
        let cancel_focused = cancel_fh.as_ref().is_some_and(|fh| fh.is_focused(window));
        let cancel_key_id = cancel_id.clone();
        let is_focused = sub_fh.as_ref().is_some_and(|fh| fh.is_focused(window));

        sub_nodes.push(
            div()
                .id(SharedString::from(format!("orch-node-{task_id}")))
                .debug_selector(move || format!("orch-node-{task_id}"))
                .group(grp.clone())
                .absolute()
                .left(px(nx - SUB_COL_W * 0.5))
                .top(px(ny - SUB_R))
                .w(px(SUB_COL_W))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(4.))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .when_some(link, |d, (tid, _)| {
                    let tid_key = tid.clone();
                    d.cursor_pointer()
                        .when_some(sub_fh, |d, fh| d.track_focus(&fh).tab_index(0))
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                this.open_linked_thread(&tid_key, false, window, cx);
                                cx.stop_propagation();
                            }
                        }))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_linked_thread(&tid, false, window, cx);
                        }))
                })
                .child(
                    div()
                        .relative()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(SUB_R * 2.0))
                        .rounded_full()
                        .bg(rgb(theme.raise))
                        .border_1()
                        .border_color(if is_focused {
                            Hsla::from(rgb(theme.acc))
                        } else if info.status == SubagentStatus::Completed {
                            Hsla::from(rgba((border_col << 8) | 0xa6))
                        } else {
                            Hsla::from(rgb(border_col))
                        })
                        .hover(|h| h.border_color(rgb(theme.focus)))
                        .child(icon(provider_icon(&info.provider), 15., ic_col))
                        .when(is_working, |circle| {
                            circle.child(
                                div()
                                    .id(SharedString::from(format!("orch-cancel-{cancel_id}")))
                                    .debug_selector({
                                        let cid = cancel_id.clone();
                                        move || format!("orch-cancel-{cid}")
                                    })
                                    .opacity(if cancel_focused { 1.0 } else { 0.65 })
                                    .group_hover(grp, |b| b.opacity(1.0))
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
                                    .border_color(rgb(if cancel_focused {
                                        theme.acc
                                    } else {
                                        theme.bad
                                    }))
                                    .cursor_pointer()
                                    .when_some(cancel_fh, |b, fh| b.track_focus(&fh).tab_index(0))
                                    .tooltip(|window, cx| {
                                        Tooltip::new("Cancelar").build(window, cx)
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_key_down(cx.listener(
                                        move |this, event: &KeyDownEvent, _, cx| {
                                            if matches!(
                                                event.keystroke.key.as_str(),
                                                "enter" | "space"
                                            ) {
                                                cx.stop_propagation();
                                                this.store.update(cx, |s, cx| {
                                                    s.cancel_subagent(&cancel_key_id, cx)
                                                });
                                            }
                                        },
                                    ))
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

    // Nó Síntese (somente quando há subagentes reais delegados; reflete estado da thread pai).
    let synth_node = layout.synth_y.map(|synth_y| {
        let (scol, ssub, ic_name, ic_col) = match snap.synth_state {
            SynthState::Ready => (
                theme.ok,
                format!("pronto · {}", total_elapsed(&snap.subagents)),
                "check",
                theme.ok,
            ),
            SynthState::Synthesizing => (theme.acc, "sintetizando".into(), "loader", theme.acc),
            SynthState::WaitingUser => (theme.warn, "aguardando você".into(), "check", theme.warn),
            SynthState::Error => (theme.bad, "interrompido".into(), "x", theme.bad),
            SynthState::Cancelled => (theme.mut_, "cancelado".into(), "x", theme.mut_),
            SynthState::Waiting => (theme.line, "aguardando".into(), "check", theme.mut_),
        };
        div()
            .id("orch-node-synth")
            .debug_selector(|| "orch-node-synth".to_owned())
            .absolute()
            .left(px((layout.stage_w - SYNTH_W) * 0.5))
            .top(px(synth_y - SYNTH_H * 0.5))
            .w(px(SYNTH_W))
            .h(px(SYNTH_H))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(9.))
            .rounded(px(14.))
            .bg(rgb(theme.raise))
            .border_1()
            .border_color(if matches!(snap.synth_state, SynthState::Ready) {
                rgba((scol << 8) | 0xa0)
            } else {
                rgb(scol)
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
                    .child(icon(ic_name, 11., ic_col)),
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
            .top(px(86.))
            .flex()
            .justify_center()
            .text_size(px(11.5))
            .text_color(rgb(theme.mut_))
            .child("Sem delegação ativa")
    });

    let anim_badge = if reduced_motion {
        Some("Mov. reduzido")
    } else if !window_active || !window_visible || modal_open {
        Some("Pausado")
    } else {
        None
    };

    let working_ids = snap.working_task_ids();
    let working_ids_key = working_ids.clone();
    let close_ids: Vec<String> = snap.subagents.iter().map(|s| s.task_id.clone()).collect();
    let close_ids_key = close_ids.clone();
    let close_tid = snap.planner_thread_id.clone();
    let close_tid_key = close_tid.clone();
    let can_dismiss = snap.can_dismiss();

    let others_strip = (!snap.others.is_empty()).then(|| {
        div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap(px(4.))
            .px(px(12.))
            .py(px(6.))
            .border_b_1()
            .border_color(rgb(theme.line))
            .children(snap.others.iter().map(|other| {
                let color = match other.tone {
                    OrchDotTone::Error => theme.bad,
                    OrchDotTone::Attention => theme.warn,
                    OrchDotTone::Active => theme.acc,
                    OrchDotTone::Done => theme.ok,
                    OrchDotTone::None => theme.mut_,
                };
                let tid = other.thread_id.clone();
                let tid_key = tid.clone();
                let fh = focus.others.get(&other.thread_id).cloned();
                let is_focused = fh.as_ref().is_some_and(|h| h.is_focused(window));
                div()
                    .id(SharedString::from(format!(
                        "orch-other-{}",
                        other.thread_id
                    )))
                    .debug_selector({
                        let id = other.thread_id.clone();
                        move || format!("orch-other-{id}")
                    })
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .h(px(20.))
                    .px(px(7.))
                    .rounded_full()
                    .bg(rgb(theme.raise))
                    .border_1()
                    .border_color(if is_focused {
                        Hsla::from(rgb(theme.acc))
                    } else {
                        Hsla::from(rgba((color << 8) | 0x66))
                    })
                    .text_size(px(10.5))
                    .text_color(rgb(theme.fg))
                    .cursor_pointer()
                    .when_some(fh, |d, h| d.track_focus(&h).tab_index(0))
                    .hover(|h| h.border_color(rgb(theme.focus)))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            this.open_linked_thread(&tid_key, true, window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_linked_thread(&tid, true, window, cx);
                    }))
                    .child(div().size(px(5.)).rounded_full().bg(rgb(color)))
                    .child(other.label.clone())
            }))
    });

    let cancel_focused = focus.cancel.is_focused(window);
    let dismiss_focused = focus.dismiss.is_focused(window);
    let files_focused = focus.files.is_focused(window);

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
                .child(cached_mascot(mascot, 36.0))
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
        .children(others_strip)
        .child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child(dot_grid)
                .child(
                    div()
                        .id("orch-stage-scroll")
                        .debug_selector(|| "orch-stage-scroll".to_owned())
                        .size_full()
                        .overflow_y_scroll()
                        .child(
                            div()
                                .w_full()
                                .min_h_full()
                                .flex()
                                .flex_col()
                                .items_center()
                                .py(px(12.))
                                .child(
                                    div()
                                        .id("orch-stage")
                                        .debug_selector(|| "orch-stage".to_owned())
                                        .relative()
                                        .flex_none()
                                        .w(px(layout.stage_w))
                                        .h(px(layout.stage_h))
                                        .child(
                                            orch_canvas.clone().cached(
                                                StyleRefinement::default()
                                                    .absolute()
                                                    .inset_0()
                                                    .size_full(),
                                            ),
                                        )
                                        .child(planner_node)
                                        .children(empty_hint)
                                        .children(sub_nodes)
                                        .children(synth_node),
                                ),
                        ),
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
                                .when(!working_ids.is_empty(), |row| {
                                    row.child(
                                        div()
                                            .id("orch-cancel-all")
                                            .debug_selector(|| "orch-cancel-all".to_owned())
                                            .px(px(8.))
                                            .py(px(3.))
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(rgb(if cancel_focused {
                                                theme.acc
                                            } else {
                                                theme.bad
                                            }))
                                            .text_size(px(11.))
                                            .text_color(rgb(theme.bad))
                                            .cursor_pointer()
                                            .track_focus(&focus.cancel)
                                            .tab_index(0)
                                            .hover(|h| h.bg(rgb(theme.hover)))
                                            .on_key_down(cx.listener(
                                                move |this, event: &KeyDownEvent, _, cx| {
                                                    if matches!(
                                                        event.keystroke.key.as_str(),
                                                        "enter" | "space"
                                                    ) {
                                                        this.store.update(cx, |s, cx| {
                                                            for id in &working_ids_key {
                                                                s.cancel_subagent(id, cx);
                                                            }
                                                        });
                                                        cx.stop_propagation();
                                                    }
                                                },
                                            ))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.store.update(cx, |s, cx| {
                                                    for id in &working_ids {
                                                        s.cancel_subagent(id, cx);
                                                    }
                                                });
                                            }))
                                            .child("Cancelar"),
                                    )
                                })
                                .when(can_dismiss, |row| {
                                    row.children(close_tid.map(|tid| {
                                        div()
                                            .id("orch-dismiss-run")
                                            .debug_selector(|| "orch-dismiss-run".to_owned())
                                            .px(px(8.))
                                            .py(px(3.))
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(rgb(if dismiss_focused {
                                                theme.acc
                                            } else if snap.phase == OrchPhase::Error {
                                                theme.bad
                                            } else {
                                                theme.line
                                            }))
                                            .text_size(px(11.))
                                            .text_color(rgb(if snap.phase == OrchPhase::Error {
                                                theme.bad
                                            } else {
                                                theme.mut_
                                            }))
                                            .cursor_pointer()
                                            .track_focus(&focus.dismiss)
                                            .tab_index(0)
                                            .hover(|h| {
                                                h.bg(rgb(theme.hover)).text_color(rgb(theme.fg))
                                            })
                                            .on_key_down(cx.listener(
                                                move |this, event: &KeyDownEvent, _, cx| {
                                                    if matches!(
                                                        event.keystroke.key.as_str(),
                                                        "enter" | "space"
                                                    ) {
                                                        if let Some(t) = close_tid_key.as_deref() {
                                                            this.close_orchestration_ids(
                                                                t,
                                                                &close_ids_key,
                                                                cx,
                                                            );
                                                        }
                                                        cx.stop_propagation();
                                                    }
                                                },
                                            ))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.close_orchestration_ids(&tid, &close_ids, cx);
                                            }))
                                            .child("Fechar")
                                    }))
                                }),
                        )
                        .child(
                            div()
                                .id("orch-goto-files")
                                .debug_selector(|| "orch-goto-files".to_owned())
                                .px(px(9.))
                                .py(px(3.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(rgb(if files_focused {
                                    theme.acc
                                } else {
                                    theme.line
                                }))
                                .bg(rgb(theme.raise))
                                .text_size(px(11.))
                                .text_color(rgb(theme.fg))
                                .cursor_pointer()
                                .track_focus(&focus.files)
                                .tab_index(0)
                                .hover(|h| h.border_color(rgb(theme.focus)))
                                .on_key_down(cx.listener(
                                    |this, event: &KeyDownEvent, window, cx| {
                                        if matches!(event.keystroke.key.as_str(), "enter" | "space")
                                        {
                                            this.set_right_panel_mode(
                                                RightPanelMode::Files,
                                                window,
                                                cx,
                                            );
                                            cx.stop_propagation();
                                        }
                                    },
                                ))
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
    fn snapshot_reflects_idle_running_done_cancelled_and_error_honestly() {
        let idle = OrchSnapshot::build(None, None, &[], vec![], vec![]);
        assert_eq!(idle.phase, OrchPhase::Idle);
        assert!(idle.subagents.is_empty());
        assert_eq!(idle.ticker, "Sem delegação ativa");
        assert_eq!(idle.pill_text(), "Orquestração");

        let running = OrchSnapshot::build(
            None,
            None,
            &[
                mk_sub("1", "completed", "sub_1"),
                mk_sub("2", "working", "sub_2"),
            ],
            vec!["thr_parent".into()],
            vec![],
        );
        assert_eq!(running.phase, OrchPhase::Running);
        assert_eq!(running.pill, "1/2");
        assert_eq!(running.pill_text(), "Orquestração · 1/2");
        assert_eq!(running.working_task_ids(), vec!["2"]);
        assert!(running.ticker.contains("Lendo shell.rs"));

        let done = OrchSnapshot::build(
            None,
            None,
            &[
                mk_sub("1", "completed", "sub_1"),
                mk_sub("2", "completed", "sub_2"),
            ],
            vec!["thr_parent".into()],
            vec![],
        );
        assert_eq!(done.phase, OrchPhase::Done);
        assert_eq!(done.pill, "2/2");

        let cancelled = OrchSnapshot::build(
            None,
            None,
            &[
                mk_sub("1", "completed", "sub_1"),
                mk_sub("2", "cancelled", "sub_2"),
            ],
            vec!["thr_parent".into()],
            vec![],
        );
        assert_eq!(cancelled.phase, OrchPhase::Cancelled);
        assert_eq!(cancelled.pill, "1 cancelado");
        assert_eq!(cancelled.pill_text(), "Orquestração · cancelado");
        assert_eq!(cancelled.subtitle, "Cancelada · revisar");
        assert_eq!(cancelled.phase.mascot_mood(), MascotMood::Idle);

        let err = OrchSnapshot::build(
            None,
            None,
            &[
                mk_sub("1", "failed", "sub_1"),
                mk_sub("2", "cancelled", "sub_2"),
            ],
            vec!["thr_parent".into()],
            vec![],
        );
        assert_eq!(err.phase, OrchPhase::Error);
        assert_eq!(err.pill, "1 falha");
        assert_eq!(err.pill_text(), "Orquestração · falha");
    }

    #[core::prelude::v1::test]
    fn layout_routes_3_plus_subagents_with_distinct_non_overlapping_channels() {
        let label_left_edge = STAGE_W * 0.31 - SUB_COL_W * 0.5;
        let label_right_edge = STAGE_W * 0.69 + SUB_COL_W * 0.5;
        for count in [0usize, 1, 2, 3, 4, 5, 6, 9, 11, 16, 24] {
            let layout = OrchLayout::for_count(count);
            assert!(layout.stage_w <= 318.0);
            for idx in 0..count {
                let (nx, ny) = layout.node_coords[idx];
                assert!(nx - SUB_COL_W * 0.5 >= 0.0);
                assert!(nx + SUB_COL_W * 0.5 <= layout.stage_w);
                assert!(ny - SUB_R >= layout.plan_y + PLAN_H * 0.5 + 16.0);
                let row = idx / 2;
                let is_left = nx <= layout.stage_w * 0.5;
                if row > 0 {
                    let gx = layout.plan_gutter_x(idx);
                    if is_left {
                        assert!(
                            gx < label_left_edge - 8.0,
                            "barramento plan esquerdo invade rótulo em count={count} idx={idx} gx={gx} label={label_left_edge}"
                        );
                    } else {
                        assert!(
                            gx > label_right_edge + 8.0,
                            "barramento plan direito invade rótulo em count={count} idx={idx} gx={gx} label={label_right_edge}"
                        );
                    }
                }
                if row + 1 < layout.rows {
                    let gx = layout.synth_gutter_x(idx);
                    if is_left {
                        assert!(
                            gx < label_left_edge - 8.0,
                            "barramento synth esquerdo invade rótulo em count={count} idx={idx} gx={gx} label={label_left_edge}"
                        );
                    } else {
                        assert!(
                            gx > label_right_edge + 8.0,
                            "barramento synth direito invade rótulo em count={count} idx={idx} gx={gx} label={label_right_edge}"
                        );
                    }
                }
                if row > 0 && row + 1 < layout.rows {
                    let pg = layout.plan_gutter_x(idx);
                    let sg = layout.synth_gutter_x(idx);
                    assert!(
                        (pg - sg).abs() >= 12.0,
                        "barramentos plan e synth muito próximos/colidem em count={count} idx={idx}: {pg} vs {sg}"
                    );
                    let p_pts = layout.plan_edge_points(idx);
                    let s_pts = layout.synth_edge_points(idx).unwrap();
                    let p_tap_y = p_pts.last().unwrap().1;
                    let s_tap_y = s_pts.first().unwrap().1;
                    assert!(
                        (s_tap_y - p_tap_y).abs() >= 12.0 && s_tap_y < ny + SUB_R,
                        "ramais horizontais invadem rótulo ou colidem em count={count} idx={idx}"
                    );
                }
            }
            if let Some(sy) = layout.synth_y {
                assert!(sy + SYNTH_H * 0.5 <= layout.stage_h);
            }
        }
    }

    #[core::prelude::v1::test]
    fn synth_state_respects_parent_thread_working_waiting_and_error() {
        let mk_thread = |state: AgentState| Thread {
            id: "thr_parent".into(),
            workspace_id: "ws1".into(),
            provider_id: "antigravity".into(),
            title: "Pai".into(),
            mode: "ask".into(),
            state,
        };
        let done_subs = [mk_sub("1", "completed", "sub_1")];

        let t_working = mk_thread(AgentState::Working);
        let s_working = OrchSnapshot::build(Some(&t_working), None, &done_subs, vec![], vec![]);
        assert_eq!(s_working.synth_state, SynthState::Synthesizing);
        assert!(s_working.subtitle.contains("Sintetizando"));
        assert_eq!(s_working.mascot_mood(), MascotMood::Thinking);
        assert_eq!(s_working.dot_tone(), OrchDotTone::Active);
        assert_eq!(s_working.pill_text(), "Orquestração · sintetizando");
        assert!(!s_working.can_dismiss());

        let t_wait = mk_thread(AgentState::WaitingApproval);
        let s_wait = OrchSnapshot::build(Some(&t_wait), None, &done_subs, vec![], vec![]);
        assert_eq!(s_wait.synth_state, SynthState::WaitingUser);
        assert_eq!(s_wait.mascot_mood(), MascotMood::Attention);
        assert_eq!(s_wait.dot_tone(), OrchDotTone::Attention);
        assert_eq!(s_wait.pill_text(), "Orquestração · aguardando");
        assert!(!s_wait.can_dismiss());

        let t_done_pending = mk_thread(AgentState::Done);
        let s_pending = OrchSnapshot::build_with_attention(
            Some(&t_done_pending),
            true,
            None,
            &done_subs,
            vec![],
            vec![],
        );
        assert_eq!(s_pending.synth_state, SynthState::WaitingUser);
        assert_eq!(s_pending.mascot_mood(), MascotMood::Attention);
        assert_eq!(s_pending.dot_tone(), OrchDotTone::Attention);
        assert!(!s_pending.can_dismiss());

        let t_err = mk_thread(AgentState::Error);
        let s_err = OrchSnapshot::build(Some(&t_err), None, &done_subs, vec![], vec![]);
        assert_eq!(s_err.synth_state, SynthState::Error);
        assert_eq!(s_err.mascot_mood(), MascotMood::Error);
        assert_eq!(s_err.dot_tone(), OrchDotTone::Error);
        assert_eq!(s_err.pill_text(), "Orquestração · falha");
        assert!(s_err.can_dismiss());

        let t_done = mk_thread(AgentState::Done);
        let s_done = OrchSnapshot::build(Some(&t_done), None, &done_subs, vec![], vec![]);
        assert_eq!(s_done.synth_state, SynthState::Ready);
        assert!(s_done.subtitle.starts_with("Concluída"));
        assert_eq!(s_done.mascot_mood(), MascotMood::Done);
        assert_eq!(s_done.dot_tone(), OrchDotTone::Done);
        assert!(s_done.can_dismiss());

        // Sem subagentes e thread pai em Error: síntese não deve virar Error falso.
        let s_empty_err = OrchSnapshot::build(Some(&t_err), None, &[], vec![], vec![]);
        assert_eq!(s_empty_err.synth_state, SynthState::Waiting);
        assert_eq!(s_empty_err.dot_tone(), OrchDotTone::None);
        assert!(s_empty_err.planner_error);

        // Precedência WaitingUser sobre Working/Cancelled quando há pendência na thread pai.
        let working_subs = [mk_sub("1", "working", "sub_1")];
        let s_wait_over_work = OrchSnapshot::build_with_attention(
            Some(&t_working),
            true,
            None,
            &working_subs,
            vec![],
            vec![],
        );
        assert_eq!(s_wait_over_work.synth_state, SynthState::WaitingUser);
        assert_eq!(s_wait_over_work.dot_tone(), OrchDotTone::Attention);

        let canc_subs = [mk_sub("1", "cancelled", "sub_1")];
        let s_wait_over_canc = OrchSnapshot::build_with_attention(
            Some(&t_wait),
            false,
            None,
            &canc_subs,
            vec![],
            vec![],
        );
        assert_eq!(s_wait_over_canc.synth_state, SynthState::WaitingUser);

        // Outros painéis: Error > Attention > Active > Done > None.
        let s_done_with_other_err = OrchSnapshot::build(
            Some(&t_done),
            None,
            &done_subs,
            vec![],
            vec![OtherOrchSummary {
                thread_id: "t2".into(),
                label: "Outro".into(),
                phase: OrchPhase::Error,
                tone: OrchDotTone::Error,
            }],
        );
        assert_eq!(
            s_done_with_other_err.effective_dot_tone(),
            OrchDotTone::Error
        );

        let s_done_with_other_att = OrchSnapshot::build(
            Some(&t_done),
            None,
            &done_subs,
            vec![],
            vec![OtherOrchSummary {
                thread_id: "t2".into(),
                label: "Outro".into(),
                phase: OrchPhase::Done,
                tone: OrchDotTone::Attention,
            }],
        );
        assert_eq!(
            s_done_with_other_att.effective_dot_tone(),
            OrchDotTone::Attention
        );

        let s_done_with_other_run = OrchSnapshot::build(
            Some(&t_done),
            None,
            &done_subs,
            vec![],
            vec![OtherOrchSummary {
                thread_id: "t2".into(),
                label: "Outro".into(),
                phase: OrchPhase::Running,
                tone: OrchDotTone::Active,
            }],
        );
        assert_eq!(
            s_done_with_other_run.effective_dot_tone(),
            OrchDotTone::Active
        );
    }

    #[core::prelude::v1::test]
    fn build_edge_path_accepts_2_and_3_point_orthogonal_trunks_and_stubs() {
        let stub = [(12.0, 144.0), (71.0, 144.0)];
        assert!(
            build_edge_path(&stub, 0.0, 0.0, true, PathBuilder::stroke(px(2.0))).is_some(),
            "ramal ortogonal de 2 pontos deve gerar Path válido"
        );
        let trunk = [(58.0, 40.0), (12.0, 40.0), (12.0, 238.0)];
        assert!(
            build_edge_path(&trunk, 0.0, 0.0, true, PathBuilder::stroke(px(2.0))).is_some(),
            "tronco ortogonal de 3 pontos deve gerar Path válido"
        );
        let mid = sample_edge(&trunk, true, 0.5);
        assert!(mid.0.is_finite() && mid.1.is_finite());
        assert!(
            build_edge_path(&[(1.0, 2.0)], 0.0, 0.0, true, PathBuilder::stroke(px(2.0))).is_none(),
            "polilinha degenerada de 1 ponto deve ser rejeitada"
        );
        assert!(
            build_edge_path(&trunk, 0.0, 0.0, false, PathBuilder::stroke(px(2.0))).is_none(),
            "curva Bézier exige 4 pontos"
        );
    }

    #[core::prelude::v1::test]
    fn bus_segment_preserves_failure_and_active_pulse_over_completed() {
        use SubagentStatus::*;
        assert_eq!(
            bus_segment_style(&[Completed, Failed, Working, Completed]),
            (Failed, true, true)
        );
        assert_eq!(
            bus_segment_style(&[Completed, Failed, Completed]),
            (Failed, true, false)
        );
        assert_eq!(
            bus_segment_style(&[Completed, Working, Cancelled]),
            (Working, false, true)
        );
        assert_eq!(
            bus_segment_style(&[Completed, Completed]),
            (Completed, false, false)
        );
        assert_eq!(bus_segment_style(&[Cancelled]), (Cancelled, false, false));
    }

    #[core::prelude::v1::test]
    fn horizontal_connector_considers_both_left_and_right_nodes() {
        use SubagentStatus::*;
        assert_eq!(connector_tone(Failed, Completed), ConnectorTone::Failed);
        assert_eq!(connector_tone(Completed, Failed), ConnectorTone::Failed);
        assert_eq!(connector_tone(Completed, Working), ConnectorTone::Handoff);
        assert_eq!(connector_tone(Working, Cancelled), ConnectorTone::Active);
        assert_eq!(connector_tone(Completed, Completed), ConnectorTone::Done);
        assert_eq!(connector_tone(Cancelled, Cancelled), ConnectorTone::Neutral);
        assert_eq!(connector_tone(Cancelled, Completed), ConnectorTone::Neutral);
    }

    #[core::prelude::v1::test]
    fn link_opens_the_subagent_conversation_when_its_origin_is_known() {
        let sub = mk_sub("1", "working", "sub_1");
        let with_child = OrchSnapshot::build(
            None,
            None,
            std::slice::from_ref(&sub),
            vec!["thr_parent".into(), "sub_1".into()],
            vec![],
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
            vec![],
        );
        assert_eq!(
            only_parent.link_for_subagent(&sub).map(|(id, _)| id),
            Some("sub_1".into())
        );

        let none = OrchSnapshot::build(None, None, std::slice::from_ref(&sub), vec![], vec![]);
        assert_eq!(none.link_for_subagent(&sub), None);
    }

    #[core::prelude::v1::test]
    fn pill_text_reports_other_panes_in_multipane() {
        let idle = OrchSnapshot::build(
            None,
            None,
            &[],
            vec![],
            vec![OtherOrchSummary {
                thread_id: "thr_b".into(),
                label: "Outro".into(),
                phase: OrchPhase::Running,
                tone: OrchDotTone::Active,
            }],
        );
        assert_eq!(idle.pill_text(), "Orquestração · +1 painel");

        let running = OrchSnapshot::build(
            None,
            None,
            &[mk_sub("1", "working", "sub_1")],
            vec![],
            vec![OtherOrchSummary {
                thread_id: "thr_b".into(),
                label: "Outro".into(),
                phase: OrchPhase::Error,
                tone: OrchDotTone::Error,
            }],
        );
        assert_eq!(running.pill_text(), "Orquestração · 0/1 · +1");
    }
}
