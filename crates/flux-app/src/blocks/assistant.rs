//! Assistente global Flux (opcional), popover de memória persistente e painel de tarefas vinculadas.

use flux_protocol::{MemoryEntry, MemoryScope, Project, SubagentStatus};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    blocks::mascot::{MascotMood, MascotView, cached_mascot},
    components::icon,
    shell::Shell,
    state::{DraftStatus, Item, Store},
    theme::Theme,
};

fn pending_permissions_in_chat(chat: &crate::state::Chat) -> Vec<(u64, String)> {
    let mut out = Vec::new();
    for turn in &chat.turns {
        for item in &turn.items {
            if let Item::Permission {
                request_id,
                title,
                allowed: None,
            } = item
            {
                out.push((*request_id, title.clone()));
            }
        }
    }
    out
}

/// Subagentes que realmente exigem acompanhamento ou atenção (exclui concluídos, cancelados e dispensados).
fn attention_subagents(store: &Store) -> Vec<&flux_protocol::SubagentInfo> {
    store
        .subagents
        .values()
        .flatten()
        .filter(|s| {
            !store.dismissed_subagents.contains(&s.task_id)
                && matches!(s.status, SubagentStatus::Working | SubagentStatus::Failed)
        })
        .collect()
}

/// Conta quantos itens pedem atenção do usuário (aprovações, perguntas, cofre, conflitos, erros ou tarefas ativas).
pub(crate) fn attention_count(store: &Store) -> usize {
    let pending_perms: usize = store
        .chats
        .values()
        .map(|c| pending_permissions_in_chat(c).len())
        .sum();
    let pending_questions = store.pending_questions.len();
    let pending_vault: usize = store.pending_vault_approvals.values().map(Vec::len).sum();
    let conflicts = store
        .file_drafts
        .values()
        .filter(|d| d.status == DraftStatus::Conflict)
        .count();
    let active_or_failed_subagents = attention_subagents(store).len();
    let open_followups = store
        .followups
        .values()
        .flatten()
        .filter(|f| !f.hidden)
        .count();
    pending_perms
        + pending_questions
        + pending_vault
        + conflicts
        + active_or_failed_subagents
        + open_followups
}

fn project_label(
    store: &Store,
    workspace_id: Option<&str>,
    project_id: Option<&str>,
) -> (Option<String>, String) {
    if let Some(pid) = project_id
        && let Some(p) = store.projects.iter().find(|p| p.id == pid)
    {
        return (Some(p.id.clone()), p.name.clone());
    }
    if let Some(ws_id) = workspace_id
        && let Some(ws) = store.workspaces.iter().find(|w| w.id == ws_id)
        && let Some(p) = store.projects.iter().find(|p| p.id == ws.project_id)
    {
        return (Some(p.id.clone()), p.name.clone());
    }
    (None, "projeto".into())
}

fn project_chip(
    id: SharedString,
    proj_id: Option<String>,
    label: String,
    color: u32,
    cx: &mut Context<Shell>,
) -> Stateful<Div> {
    let clickable = proj_id.is_some();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .px(px(7.))
        .h(px(20.))
        .rounded(px(6.))
        .bg(rgba((color << 8) | 0x20))
        .border_1()
        .border_color(rgba((color << 8) | 0x45))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(color))
        .whitespace_nowrap()
        .when(clickable, |d| {
            let pid = proj_id.unwrap();
            d.cursor_pointer()
                .hover(|h| h.opacity(0.85))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.assistant_open = false;
                    this.memory_open = false;
                    this.vault_open = false;
                    this.vault_form.clear_secret(window, cx);
                    this.store.update(cx, |s, cx| s.focus_project(&pid, cx));
                    cx.notify();
                }))
        })
        .child(format!("#{label}"))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn assistant_header(
    project_count: usize,
    mood: MascotMood,
    mascot: &Entity<MascotView>,
    memory_open: bool,
    vault_open: bool,
    memory_enabled: bool,
    connected: bool,
    ui_privileged: bool,
    memory_count: usize,
    vault_count: usize,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let mem_effective = memory_enabled && connected && ui_privileged;
    let (mem_toggle_color, mem_toggle_label, mem_toggle_tip) = if !connected {
        (
            theme.warn,
            "Contexto offline",
            "Sem conexão com o daemon — memórias não são enviadas.",
        )
    } else if !ui_privileged {
        (
            theme.warn,
            "Contexto indisponível",
            "Canal não autenticado — contexto de memória indisponível.",
        )
    } else if memory_enabled {
        (
            theme.ok,
            "Contexto ativo",
            "Incluir memórias confirmadas como contexto opcional nos prompts",
        )
    } else {
        (
            theme.mut_,
            "Contexto desativado",
            "Ative o contexto no popover Memória.",
        )
    };
    let proj_text = if project_count == 1 {
        "1 projeto".to_owned()
    } else {
        format!("{project_count} projetos")
    };
    let mem_label = if memory_count > 0 {
        format!("Memória · {memory_count}")
    } else {
        "Memória".to_owned()
    };
    let vault_label = if vault_count > 0 {
        format!("Cofre ({vault_count})")
    } else {
        "Cofre".to_owned()
    };

    div()
        .flex()
        .flex_none()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(rgb(theme.line))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .child(cached_mascot(mascot, 32.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(theme.fg))
                                        .child("Flux Bot"),
                                )
                                .child(
                                    div()
                                        .id("flux-mood-badge")
                                        .debug_selector(|| "flux-mood-badge".to_owned())
                                        .flex()
                                        .items_center()
                                        .h(px(18.))
                                        .px(px(6.))
                                        .rounded_full()
                                        .bg(rgb(theme.raise))
                                        .border_1()
                                        .border_color(rgb(theme.line))
                                        .text_size(px(10.5))
                                        .text_color(rgb(theme.mut_))
                                        .child(mood.label()),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(theme.mut_))
                                .child(format!("Assistente global · {proj_text}")),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .id("flux-mem-btn")
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .h(px(26.))
                        .px(px(9.))
                        .rounded_full()
                        .border_1()
                        .border_color(rgb(if memory_open { theme.acc } else { theme.line }))
                        .bg(rgb(if memory_open { theme.raise } else { theme.pane }))
                        .text_size(px(11.5))
                        .text_color(rgb(if memory_open { theme.acc } else { theme.fg }))
                        .cursor_pointer()
                        .hover(|h| h.bg(rgb(theme.hover)))
                        .tooltip(|window, cx| {
                            Tooltip::new("Memória persistente (global e por projeto)")
                                .build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.memory_open = !this.memory_open;
                            if this.memory_open {
                                this.vault_open = false;
                                this.vault_form.clear_secret(window, cx);
                                this.store.update(cx, |s, _| s.refresh_memories());
                            }
                            cx.notify();
                        }))
                        .child(icon(
                            "file",
                            12.,
                            if memory_open { theme.acc } else { theme.mut_ },
                        ))
                        .child(mem_label),
                )
                .child(
                    div()
                        .id("flux-vault-btn")
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .h(px(26.))
                        .px(px(9.))
                        .rounded_full()
                        .border_1()
                        .border_color(rgb(if vault_open { theme.acc } else { theme.line }))
                        .bg(rgb(if vault_open { theme.raise } else { theme.pane }))
                        .text_size(px(11.5))
                        .text_color(rgb(if vault_open { theme.acc } else { theme.fg }))
                        .cursor_pointer()
                        .hover(|h| h.bg(rgb(theme.hover)))
                        .tooltip(|window, cx| {
                            Tooltip::new("Cofre (escopos e revogação)").build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.vault_open = !this.vault_open;
                            if this.vault_open {
                                this.memory_open = false;
                                this.vault_form.local_error = None;
                                this.store.update(cx, |s, _| s.refresh_vault());
                            } else {
                                this.vault_form.clear_secret(window, cx);
                            }
                            cx.notify();
                        }))
                        .child(icon(
                            "shield",
                            12.,
                            if vault_open { theme.acc } else { theme.mut_ },
                        ))
                        .child(vault_label),
                )
                .child(
                    div()
                        .id("flux-memory-status")
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .h(px(26.))
                        .px(px(9.))
                        .rounded_full()
                        .border_1()
                        .border_color(rgb(if mem_effective {
                            theme.ok
                        } else if !connected || !ui_privileged {
                            theme.warn
                        } else {
                            theme.line
                        }))
                        .bg(rgb(theme.pane))
                        .text_size(px(11.5))
                        .text_color(rgb(mem_toggle_color))
                        .tooltip(move |window, cx| Tooltip::new(mem_toggle_tip).build(window, cx))
                        .when(!connected || !ui_privileged, |el| el.opacity(0.85))
                        .child(div().size(px(6.)).rounded_full().bg(rgb(mem_toggle_color)))
                        .child(mem_toggle_label),
                )
                .child(
                    div()
                        .id("flux-back-projects")
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .h(px(26.))
                        .px(px(9.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .bg(rgb(theme.pane))
                        .text_size(px(11.5))
                        .text_color(rgb(theme.mut_))
                        .cursor_pointer()
                        .hover(|h| h.bg(rgb(theme.hover)).text_color(rgb(theme.fg)))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.assistant_open = false;
                            this.memory_open = false;
                            this.vault_open = false;
                            this.vault_form.clear_secret(window, cx);
                            cx.notify();
                        }))
                        .child("Voltar aos projetos"),
                ),
        )
        .into_any_element()
}

pub(crate) struct AssistantTasksSnapshot {
    pub(crate) permissions: Vec<(String, u64, String, Option<String>, String)>,
    pub(crate) questions: Vec<(String, String, String, Option<String>, String)>,
    pub(crate) vault_approvals: Vec<(flux_protocol::VaultApprovalRequest, Option<String>, String)>,
    pub(crate) conflicts: Vec<(String, String, Option<String>, String)>,
    pub(crate) subagents: Vec<(flux_protocol::SubagentInfo, Option<String>, String)>,
    pub(crate) followups: Vec<(flux_protocol::FollowupTask, Option<String>, String)>,
}

impl AssistantTasksSnapshot {
    pub(crate) fn from_store(store: &Store) -> Self {
        let mut permissions = Vec::new();
        for (tid, chat) in &store.chats {
            let ws = store
                .threads
                .iter()
                .find(|t| &t.id == tid)
                .map(|t| t.workspace_id.as_str());
            let (pid, pname) = project_label(store, ws, None);
            for (req_id, title) in pending_permissions_in_chat(chat) {
                permissions.push((tid.clone(), req_id, title, pid.clone(), pname.clone()));
            }
        }
        let mut questions = Vec::new();
        for (tid, q) in &store.pending_questions {
            let ws = store
                .threads
                .iter()
                .find(|t| &t.id == tid)
                .map(|t| t.workspace_id.as_str());
            let (pid, pname) = project_label(store, ws, None);
            let summary = q
                .questions
                .first()
                .map(|item| item.question.clone())
                .unwrap_or_else(|| "Pergunta pendente".into());
            questions.push((tid.clone(), q.request_id.clone(), summary, pid, pname));
        }
        let mut conflicts = Vec::new();
        for ((ws_id, path), draft) in &store.file_drafts {
            if draft.status != DraftStatus::Conflict {
                continue;
            }
            let (pid, pname) = project_label(store, Some(ws_id.as_str()), None);
            conflicts.push((ws_id.clone(), path.clone(), pid, pname));
        }
        let mut subagents = Vec::new();
        // Pendentes primeiro; depois as conversas já encerradas dos subagentes do assistente.
        let finished = store
            .assistant_thread_id
            .as_ref()
            .and_then(|id| store.subagents.get(id))
            .into_iter()
            .flatten()
            .filter(|s| {
                matches!(
                    s.status,
                    SubagentStatus::Completed | SubagentStatus::Cancelled
                )
            });
        for sub in attention_subagents(store).into_iter().chain(finished) {
            let ws = store
                .threads
                .iter()
                .find(|t| t.id == sub.parent_thread_id)
                .map(|t| t.workspace_id.as_str());
            let (pid, pname) = project_label(store, ws, None);
            subagents.push((sub.clone(), pid, pname));
        }
        let mut followups = Vec::new();
        for fu in store.followups.values().flatten().filter(|f| !f.hidden) {
            let (pid, pname) = project_label(store, Some(fu.workspace_id.as_str()), None);
            followups.push((fu.clone(), pid, pname));
        }
        let mut vault_approvals = Vec::new();
        for req in store.pending_vault_approvals.values().flatten() {
            let ws = store
                .threads
                .iter()
                .find(|t| t.id == req.thread_id)
                .map(|t| t.workspace_id.as_str());
            let (pid, pname) = project_label(store, ws, req.project_id.as_deref());
            vault_approvals.push((req.clone(), pid, pname));
        }
        Self {
            permissions,
            questions,
            vault_approvals,
            conflicts,
            subagents,
            followups,
        }
    }
}

pub(crate) fn attention_and_tasks_section(
    snap: AssistantTasksSnapshot,
    expanded: bool,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Option<AnyElement> {
    let mut rows: Vec<AnyElement> = Vec::new();

    for (tid, req_id, title, pid, pname) in snap.permissions {
        let tid_open = tid.clone();
        rows.push(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py(px(7.))
                .border_t_1()
                .border_color(rgb(theme.line))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .child(project_chip(
                            SharedString::from(format!("att-perm-p-{tid}-{req_id}")),
                            pid,
                            pname,
                            theme.warn,
                            cx,
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(theme.fg))
                                .child(format!("Aprovação: {title}")),
                        ),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("att-perm-open-{tid}-{req_id}")))
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(theme.warn))
                        .text_size(px(11.))
                        .text_color(rgb(theme.warn))
                        .cursor_pointer()
                        .hover(|h| h.bg(rgb(theme.hover)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.assistant_open = false;
                            this.memory_open = false;
                            this.vault_open = false;
                            this.vault_form.clear_secret(window, cx);
                            this.store.update(cx, |s, cx| {
                                s.open_followup_history(&tid_open, cx);
                            });
                            cx.notify();
                        }))
                        .child("Abrir"),
                )
                .into_any_element(),
        );
    }

    for (tid, req_id, summary, pid, pname) in snap.questions {
        let tid_open = tid;
        rows.push(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py(px(7.))
                .border_t_1()
                .border_color(rgb(theme.line))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .child(project_chip(
                            SharedString::from(format!("att-q-p-{req_id}")),
                            pid,
                            pname,
                            theme.warn,
                            cx,
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(theme.fg))
                                .child(summary),
                        ),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("att-q-open-{req_id}")))
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .text_size(px(11.))
                        .text_color(rgb(theme.fg))
                        .cursor_pointer()
                        .hover(|h| h.bg(rgb(theme.hover)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.assistant_open = false;
                            this.memory_open = false;
                            this.vault_open = false;
                            this.vault_form.clear_secret(window, cx);
                            this.store.update(cx, |s, cx| {
                                s.open_followup_history(&tid_open, cx);
                            });
                            cx.notify();
                        }))
                        .child("Responder"),
                )
                .into_any_element(),
        );
    }

    for (req, pid, pname) in snap.vault_approvals {
        let tid_open = req.thread_id.clone();
        let origin_tag = if req.caller_unverified {
            " · origem não verificada"
        } else {
            ""
        };
        rows.push(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py(px(7.))
                .border_t_1()
                .border_color(rgb(theme.line))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .child(project_chip(
                            SharedString::from(format!("att-vlt-p-{}", req.request_id)),
                            pid,
                            pname,
                            theme.warn,
                            cx,
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(theme.fg))
                                .child(format!(
                                    "Cofre ({}): {}{origin_tag}",
                                    req.entry_name, req.purpose
                                )),
                        ),
                )
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "att-vlt-open-{}",
                            req.request_id
                        )))
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(theme.warn))
                        .text_size(px(11.))
                        .text_color(rgb(theme.warn))
                        .cursor_pointer()
                        .hover(|h| h.bg(rgb(theme.hover)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.assistant_open = false;
                            this.memory_open = false;
                            this.vault_open = false;
                            this.vault_form.clear_secret(window, cx);
                            this.store.update(cx, |s, cx| {
                                s.open_followup_history(&tid_open, cx);
                            });
                            cx.notify();
                        }))
                        .child("Revisar"),
                )
                .into_any_element(),
        );
    }

    for (ws_id, path, pid, pname) in snap.conflicts {
        let ws_open = ws_id.clone();
        let path_open = path.clone();
        rows.push(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py(px(7.))
                .border_t_1()
                .border_color(rgb(theme.line))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .child(project_chip(
                            SharedString::from(format!("att-cf-p-{ws_id}-{path}")),
                            pid,
                            pname,
                            theme.warn,
                            cx,
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(theme.fg))
                                .child(format!("Conflito em {path}")),
                        ),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("att-cf-open-{ws_id}-{path}")))
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(theme.acc))
                        .text_size(px(11.))
                        .text_color(rgb(theme.acc))
                        .cursor_pointer()
                        .hover(|h| h.bg(rgb(theme.hover)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_conflict_in_editor(
                                ws_open.clone(),
                                path_open.clone(),
                                window,
                                cx,
                            );
                        }))
                        .child("Abrir editor"),
                )
                .into_any_element(),
        );
    }

    for (sub, pid, pname) in snap.subagents {
        let (dot_color, status_text) = match sub.status {
            SubagentStatus::Working => (theme.acc, "Trabalhando"),
            SubagentStatus::Completed => (theme.ok, "Concluído"),
            SubagentStatus::Failed => (theme.bad, "Erro"),
            SubagentStatus::Cancelled => (theme.mut_, "Cancelado"),
        };
        let model_lbl = sub.model.as_deref().unwrap_or(&sub.provider);
        let task_id = sub.task_id.clone();
        let child_id = sub.child_thread_id.clone();
        let is_working = sub.status == SubagentStatus::Working;
        let wt = (sub.isolation == "worktree").then_some(" · worktree");
        rows.push(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py(px(7.))
                .border_t_1()
                .border_color(rgb(theme.line))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .child(
                            div()
                                .flex_none()
                                .size(px(7.))
                                .rounded_full()
                                .bg(rgb(dot_color)),
                        )
                        .child(project_chip(
                            SharedString::from(format!("att-sub-p-{}", sub.task_id)),
                            pid,
                            pname,
                            theme.acc,
                            cx,
                        ))
                        .child(
                            div()
                                .id(SharedString::from(format!("att-sub-open-{}", sub.task_id)))
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(theme.fg))
                                .cursor_pointer()
                                .hover(|h| h.text_color(rgb(theme.acc)))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_linked_thread(&child_id, false, window, cx);
                                }))
                                .child(format!(
                                    "{} · {} ({model_lbl}{}) · {status_text}",
                                    sub.role,
                                    sub.title,
                                    wt.unwrap_or("")
                                )),
                        ),
                )
                .when(is_working, |row| {
                    row.child(
                        div()
                            .id(SharedString::from(format!(
                                "att-sub-cancel-{}",
                                sub.task_id
                            )))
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
                                this.store
                                    .update(cx, |s, cx| s.cancel_subagent(&task_id, cx));
                            }))
                            .child("Cancelar"),
                    )
                })
                .into_any_element(),
        );
    }

    for (fu, pid, pname) in snap.followups {
        let tid_open = fu.thread_id.clone();
        let waiting = fu.status == "waiting";
        let color = if waiting { theme.warn } else { theme.acc };
        let status_lbl = if waiting { "Aguardando" } else { "Paralelo" };
        rows.push(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py(px(7.))
                .border_t_1()
                .border_color(rgb(theme.line))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .child(div().flex_none().size(px(7.)).rounded_full().bg(rgb(color)))
                        .child(project_chip(
                            SharedString::from(format!("att-fu-p-{}", fu.id)),
                            pid,
                            pname,
                            color,
                            cx,
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(theme.fg))
                                .child(format!("{} · {status_lbl}", fu.title)),
                        ),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("att-fu-open-{}", fu.id)))
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .text_size(px(11.))
                        .text_color(rgb(theme.fg))
                        .cursor_pointer()
                        .hover(|h| h.bg(rgb(theme.hover)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.assistant_open = false;
                            this.memory_open = false;
                            this.vault_open = false;
                            this.vault_form.clear_secret(window, cx);
                            this.store.update(cx, |s, cx| {
                                s.open_followup_history(&tid_open, cx);
                            });
                            cx.notify();
                        }))
                        .child("Abrir"),
                )
                .into_any_element(),
        );
    }

    let total = rows.len();
    if total == 0 {
        return None;
    }
    let dot_color = theme.warn;
    let head_text = if total == 1 {
        "Atenção · 1 pendente".to_owned()
    } else {
        format!("Atenção · {total} pendentes")
    };

    Some(
        div()
            .mx_3()
            .mt_2()
            .rounded(px(9.))
            .border_1()
            .border_color(rgb(theme.line))
            .bg(rgb(theme.pane))
            .overflow_hidden()
            .child(
                div()
                    .id("flux-tasks-toggle")
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py(px(7.))
                    .cursor_pointer()
                    .hover(|h| h.bg(rgb(theme.hover)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.assistant_tasks_open = !this.assistant_tasks_open;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme.fg))
                            .child(div().size(px(7.)).rounded_full().bg(rgb(dot_color)))
                            .child(head_text),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme.mut_))
                            .child(if expanded { "Ocultar" } else { "Mostrar" }),
                    ),
            )
            .when(expanded, |box_el| {
                box_el.child(
                    div()
                        .id("flux-tasks-scroll")
                        .flex()
                        .flex_col()
                        .max_h(px(190.))
                        .overflow_y_scroll()
                        .children(rows),
                )
            })
            .into_any_element(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn memory_popover(
    memories: &[MemoryEntry],
    memory_error: Option<&str>,
    connected: bool,
    ui_privileged: bool,
    memory_enabled: bool,
    scope: MemoryScope,
    active_project: Option<&Project>,
    input: &Entity<InputState>,
    edit_id: Option<&str>,
    edit_input: &Entity<InputState>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let can_write = connected && ui_privileged;
    let project_id = active_project.map(|p| p.id.as_str());
    let project_tab_label = match active_project {
        Some(p) => format!("Projeto (#{})", p.name),
        None => "Projeto".to_owned(),
    };
    let filtered: Vec<&MemoryEntry> = memories
        .iter()
        .filter(|m| match scope {
            MemoryScope::Global => m.scope == MemoryScope::Global,
            MemoryScope::Project => {
                m.scope == MemoryScope::Project
                    && project_id.is_some()
                    && m.project_id.as_deref() == project_id
            }
        })
        .collect();

    let scope_btn = |id: &'static str, target: MemoryScope, label: String, enabled: bool| {
        let active = scope == target;
        div()
            .id(id)
            .px(px(9.))
            .py(px(3.))
            .rounded(px(5.))
            .text_size(px(11.5))
            .font_weight(if active {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .text_color(rgb(if !enabled {
                theme.mut_
            } else if active {
                theme.fg
            } else {
                theme.mut_
            }))
            .when(active, |b| b.bg(rgb(theme.raise)))
            .when(enabled, |b| {
                b.cursor_pointer()
                    .hover(|h| h.bg(rgb(theme.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.memory_scope = target;
                        this.memory_edit_id = None;
                        cx.notify();
                    }))
            })
            .child(label)
    };

    let items: Vec<AnyElement> = if scope == MemoryScope::Project && active_project.is_none() {
        vec![
            div()
                .py_2()
                .text_size(px(12.))
                .text_color(rgb(theme.mut_))
                .child("Selecione um projeto para gerenciar memórias deste escopo.")
                .into_any_element(),
        ]
    } else if filtered.is_empty() {
        vec![
            div()
                .py_2()
                .text_size(px(12.))
                .text_color(rgb(theme.mut_))
                .child("Nenhuma memória confirmada neste escopo.")
                .into_any_element(),
        ]
    } else {
        filtered
            .into_iter()
            .map(|entry| {
                let is_editing = edit_id == Some(entry.id.as_str());
                let entry_id_edit = entry.id.clone();
                let entry_content_edit = entry.content.clone();
                let entry_id_save = entry.id.clone();
                let entry_id_del = entry.id.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .py(px(7.))
                    .border_b_1()
                    .border_color(rgb(theme.line))
                    .when(is_editing, |row| {
                        row.child(
                            div()
                                .rounded(px(6.))
                                .border_1()
                                .border_color(rgb(theme.focus))
                                .bg(rgb(theme.bg))
                                .px_2()
                                .py_1()
                                .child(Input::new(edit_input).appearance(false)),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .id(SharedString::from(format!("mem-cancel-{}", entry.id)))
                                        .px(px(8.))
                                        .py(px(3.))
                                        .rounded(px(6.))
                                        .border_1()
                                        .border_color(rgb(theme.line))
                                        .text_size(px(11.))
                                        .text_color(rgb(theme.mut_))
                                        .cursor_pointer()
                                        .hover(|h| h.bg(rgb(theme.hover)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.memory_edit_id = None;
                                            cx.notify();
                                        }))
                                        .child("Cancelar"),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("mem-save-{}", entry.id)))
                                        .px(px(8.))
                                        .py(px(3.))
                                        .rounded(px(6.))
                                        .border_1()
                                        .border_color(rgb(theme.acc))
                                        .text_size(px(11.))
                                        .text_color(rgb(theme.acc))
                                        .cursor_pointer()
                                        .hover(|h| h.bg(rgb(theme.hover)))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let next =
                                                this.memory_edit_input.read(cx).value().to_string();
                                            this.store.update(cx, |s, _| {
                                                s.update_memory(entry_id_save.clone(), next, true);
                                            });
                                            this.memory_edit_id = None;
                                            cx.notify();
                                        }))
                                        .child("Salvar"),
                                ),
                        )
                    })
                    .when(!is_editing, |row| {
                        row.child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(theme.fg))
                                .child(entry.content.clone()),
                        )
                        .when(can_write, |row| {
                            row.child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "mem-edit-{}",
                                                entry.id
                                            )))
                                            .px(px(7.))
                                            .py(px(2.))
                                            .rounded(px(5.))
                                            .border_1()
                                            .border_color(rgb(theme.line))
                                            .text_size(px(11.))
                                            .text_color(rgb(theme.mut_))
                                            .cursor_pointer()
                                            .hover(|h| {
                                                h.bg(rgb(theme.hover)).text_color(rgb(theme.fg))
                                            })
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.memory_edit_id = Some(entry_id_edit.clone());
                                                let content = entry_content_edit.clone();
                                                this.memory_edit_input.update(cx, |inp, cx| {
                                                    inp.set_value(content, window, cx);
                                                    inp.focus(window, cx);
                                                });
                                                cx.notify();
                                            }))
                                            .child("Editar"),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("mem-del-{}", entry.id)))
                                            .px(px(7.))
                                            .py(px(2.))
                                            .rounded(px(5.))
                                            .border_1()
                                            .border_color(rgb(theme.line))
                                            .text_size(px(11.))
                                            .text_color(rgb(theme.bad))
                                            .cursor_pointer()
                                            .hover(|h| h.bg(rgb(theme.hover)))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.store.update(cx, |s, _| {
                                                    s.delete_memory(entry_id_del.clone());
                                                });
                                                cx.notify();
                                            }))
                                            .child("Excluir"),
                                    ),
                            )
                        })
                    })
                    .into_any_element()
            })
            .collect()
    };

    let can_add_here = can_write && (scope == MemoryScope::Global || active_project.is_some());

    div()
        .id("memory-popover")
        .absolute()
        .top(px(50.))
        .right(px(12.))
        .w(px(380.))
        .max_w(relative(0.92))
        .max_h(px(440.))
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded(px(10.))
        .bg(rgb(theme.pane))
        .border_1()
        .border_color(rgb(theme.line))
        .shadow_lg()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme.fg))
                        .child("Memória persistente (local)"),
                )
                .child(
                    div()
                        .id("mem-close")
                        .size(px(22.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .cursor_pointer()
                        .hover(|h| h.bg(rgb(theme.hover)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.memory_open = false;
                            cx.notify();
                        }))
                        .child(icon("x", 13., theme.mut_)),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.mut_))
                        .child("Ao ativar, as próximas mensagens do assistente incluem memórias globais e dos projetos mencionados com #."),
                )
                .child(
                    div()
                        .id("mem-context-toggle")
                        .self_start()
                        .px(px(9.))
                        .py(px(4.))
                        .rounded(px(5.))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .text_size(px(11.5))
                        .text_color(rgb(if can_write { theme.fg } else { theme.mut_ }))
                        .when(can_write, |el| {
                            el.cursor_pointer()
                                .hover(|h| h.bg(rgb(theme.hover)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.store.update(cx, |s, cx| {
                                        s.set_memory_enabled(!memory_enabled, cx);
                                    });
                                }))
                        })
                        .child(if memory_enabled {
                            "Desativar contexto de memória"
                        } else {
                            "Ativar contexto de memória"
                        }),
                ),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .gap(px(2.))
                .p(px(2.))
                .rounded(px(7.))
                .border_1()
                .border_color(rgb(theme.line))
                .bg(rgb(theme.pane))
                .child(scope_btn("mem-scope-global", MemoryScope::Global, "Global".into(), true))
                .child(scope_btn(
                    "mem-scope-project",
                    MemoryScope::Project,
                    project_tab_label,
                    true,
                )),
        )
        .when(!connected, |el| {
            el.child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.warn))
                    .child("Sem conexão com o daemon."),
            )
        })
        .when(connected && !ui_privileged, |el| {
            el.child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.warn))
                    .child("Canal não autenticado — alteração de memória indisponível."),
            )
        })
        .when_some(memory_error, |el, err| {
            el.child(
                div()
                    .px_2()
                    .py_1()
                    .rounded(px(6.))
                    .bg(rgba((theme.bad << 8) | 0x1A))
                    .border_1()
                    .border_color(rgba((theme.bad << 8) | 0x55))
                    .text_size(px(11.5))
                    .text_color(rgb(theme.bad))
                    .child(err.to_owned()),
            )
        })
        .child(
            div()
                .id("flux-mem-scroll")
                .flex()
                .flex_col()
                .max_h(px(210.))
                .overflow_y_scroll()
                .children(items),
        )
        .when(can_add_here, |el| {
            el.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .pt_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .rounded(px(7.))
                            .border_1()
                            .border_color(rgb(theme.line))
                            .bg(rgb(theme.bg))
                            .px_2()
                            .py(px(4.))
                            .child(Input::new(input).appearance(false)),
                    )
                    .child(
                        div()
                            .id("mem-add-confirm")
                            .flex_none()
                            .px(px(9.))
                            .py(px(5.))
                            .rounded(px(7.))
                            .bg(rgb(theme.acc))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(if theme.dark { 0x05070c } else { 0xffffff }))
                            .cursor_pointer()
                            .hover(|h| h.opacity(0.9))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_new_memory(window, cx);
                            }))
                            .child("Confirmar e salvar"),
                    ),
            )
        })
        .child(
            div()
                .text_size(px(10.5))
                .text_color(rgb(theme.mut_))
                .child("Apenas contexto confirmado. Segredos identificados são bloqueados. Contexto opcional conforme provedor; sem garantia de compactação universal."),
        )
        .into_any_element()
}
