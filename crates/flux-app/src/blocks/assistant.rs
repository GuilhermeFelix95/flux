//! Assistente global Flux (opcional), popover de memória persistente e painel de tarefas vinculadas.

use flux_protocol::{MemoryEntry, MemoryScope, Project, SubagentStatus, tr, trf};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    blocks::mascot::{MascotMood, MascotView, cached_mascot},
    blocks::panel,
    components::{hover_action, icon_button_colored, switch_track},
    shell::Shell,
    state::{DraftStatus, Item, Store},
    theme::Theme,
};

fn pending_permissions_in_chat(chat: &crate::state::Chat) -> Vec<(u64, String)> {
    let mut out = Vec::new();
    // Pedido sem resposta de um turno encerrado já não pode ser aprovado.
    for turn in chat.turns.iter().filter(|turn| turn.running) {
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
    // Cada bot mostra as próprias pendências na linha dele.
    let other = |id: &String| !store.bot_threads.iter().any(|bot| &bot.id == id);
    let pending_perms: usize = store
        .chats
        .iter()
        .filter(|(id, _)| other(id))
        .map(|(_, c)| pending_permissions_in_chat(c).len())
        .sum();
    let pending_questions = store
        .pending_questions
        .keys()
        .filter(|id| other(id))
        .count();
    let pending_vault: usize = store
        .pending_vault_approvals
        .iter()
        .filter(|(id, _)| other(id))
        .map(|(_, pending)| pending.len())
        .sum();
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
    (None, tr!("projeto", "project").into())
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
        .rounded(px(crate::theme::radius::MD))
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
    mood: MascotMood,
    mascot: &Entity<MascotView>,
    memory_open: bool,
    vault_open: bool,
    connected: bool,
    ui_privileged: bool,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    div()
        .flex()
        .flex_none()
        .flex_1()
        .min_w_0()
        .items_center()
        .justify_between()
        .gap_2()
        .pl_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .child(cached_mascot(mascot, 26.0))
                .child(
                    div().flex().flex_col().min_w_0().child(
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
                                    .text_size(px(10.5))
                                    .text_color(rgb(theme.mut_))
                                    .child(mood.label()),
                            ),
                    ),
                ),
        )
        .child(
            div().flex().flex_none().items_center().gap(px(6.)).child(
                icon_button_colored(
                    "flux-panel-btn",
                    theme,
                    "settings",
                    if !connected || !ui_privileged {
                        theme.warn
                    } else if memory_open || vault_open {
                        theme.fg
                    } else {
                        theme.mut_
                    },
                    tr!("Memória, cofre e acessos", "Memory, vault and access"),
                )
                .debug_selector(|| "flux-panel-btn".into())
                .when(memory_open || vault_open, |b| b.bg(rgb(theme.raise)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.memory_open || this.vault_open {
                        this.memory_open = false;
                        this.vault_open = false;
                        this.vault_form.clear_secret(window, cx);
                        cx.notify();
                    } else {
                        this.show_memory_tab(window, cx);
                    }
                })),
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
                .unwrap_or_else(|| tr!("Pergunta pendente", "Pending question").into());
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
                            theme.mut_,
                            cx,
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(theme.fg))
                                .child(trf!("Aprovação: {title}", "Approval: {title}")),
                        ),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("att-perm-open-{tid}-{req_id}")))
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(crate::theme::radius::MD))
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
                        .child(tr!("Abrir", "Open")),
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
                            theme.mut_,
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
                        .rounded(px(crate::theme::radius::MD))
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
                        .child(tr!("Responder", "Answer")),
                )
                .into_any_element(),
        );
    }

    for (req, pid, pname) in snap.vault_approvals {
        let tid_open = req.thread_id.clone();
        let origin_tag = if req.caller_unverified {
            tr!(" · origem não verificada", " · unverified origin")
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
                            theme.mut_,
                            cx,
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(theme.fg))
                                .child(trf!(
                                    "Cofre ({}): {}{}",
                                    "Vault ({}): {}{}",
                                    req.entry_name,
                                    req.purpose,
                                    origin_tag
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
                        .rounded(px(crate::theme::radius::MD))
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
                        .child(tr!("Revisar", "Review")),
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
                            theme.mut_,
                            cx,
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(theme.fg))
                                .child(trf!("Conflito em {path}", "Conflict in {path}")),
                        ),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("att-cf-open-{ws_id}-{path}")))
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(crate::theme::radius::MD))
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
                        .child(tr!("Abrir editor", "Open editor")),
                )
                .into_any_element(),
        );
    }

    for (sub, pid, pname) in snap.subagents {
        let (dot_color, status_text) = match sub.status {
            SubagentStatus::Working => (theme.acc, tr!("Trabalhando", "Working")),
            SubagentStatus::Completed => (theme.ok, tr!("Concluído", "Completed")),
            SubagentStatus::Failed => (theme.bad, tr!("Erro", "Error")),
            SubagentStatus::Cancelled => (theme.mut_, tr!("Cancelado", "Cancelled")),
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
                            .rounded(px(crate::theme::radius::MD))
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
                            .child(tr!("Cancelar", "Cancel")),
                    )
                })
                .into_any_element(),
        );
    }

    for (fu, pid, pname) in snap.followups {
        let tid_open = fu.thread_id.clone();
        let waiting = fu.status == "waiting";
        let color = if waiting { theme.warn } else { theme.info };
        let status_lbl = if waiting {
            tr!("Aguardando", "Waiting")
        } else {
            tr!("Paralelo", "Parallel")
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
                        .rounded(px(crate::theme::radius::MD))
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
                        .child(tr!("Abrir", "Open")),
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
        tr!("Atenção · 1 pendente", "Attention · 1 pending").to_owned()
    } else {
        trf!("Atenção · {total} pendentes", "Attention · {total} pending")
    };

    Some(
        div()
            .w_full()
            .max_w(px(680.))
            .mx_auto()
            .mt_2()
            .rounded(px(crate::theme::radius::LG))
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
                    .child(div().text_size(px(11.)).text_color(rgb(theme.mut_)).child(
                        if expanded {
                            tr!("Ocultar", "Hide")
                        } else {
                            tr!("Mostrar", "Show")
                        },
                    )),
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
        Some(p) => trf!("Projeto (#{})", "Project (#{})", p.name),
        None => tr!("Projeto", "Project").to_owned(),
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

    let scope_btn = |id: &'static str, target: MemoryScope, label: String| {
        panel::segment(theme, id, label, scope == target).on_click(cx.listener(
            move |this, _, _, cx| {
                this.memory_scope = target;
                this.memory_edit_id = None;
                cx.notify();
            },
        ))
    };
    let scopes = vec![
        scope_btn("mem-scope-global", MemoryScope::Global, "Global".into()),
        scope_btn("mem-scope-project", MemoryScope::Project, project_tab_label),
    ];

    let hint = |text: &'static str| {
        div()
            .py_3()
            .text_center()
            .text_size(px(12.))
            .text_color(rgb(theme.mut_))
            .child(text)
            .into_any_element()
    };
    let items: Vec<AnyElement> = if scope == MemoryScope::Project && active_project.is_none() {
        vec![hint(tr!(
            "Selecione um projeto para ver a memória dele.",
            "Select a project to view its memory."
        ))]
    } else if filtered.is_empty() {
        vec![hint(tr!("Nada guardado ainda.", "Nothing saved yet."))]
    } else {
        filtered
            .into_iter()
            .map(|entry| {
                let is_editing = edit_id == Some(entry.id.as_str());
                let entry_id_edit = entry.id.clone();
                let content_edit = entry.content.clone();
                let entry_id_save = entry.id.clone();
                let entry_id_del = entry.id.clone();
                let group = SharedString::from(format!("mem-row-{}", entry.id));
                if is_editing {
                    return div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .p_2()
                        .rounded(px(crate::theme::radius::MD))
                        .bg(rgb(theme.raise))
                        .child(Input::new(edit_input).appearance(false))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .child(
                                    panel::quiet(
                                        theme,
                                        SharedString::from(format!("mem-cancel-{}", entry.id)),
                                        tr!("Cancelar", "Cancel"),
                                        theme.mut_,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.memory_edit_id = None;
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    panel::quiet(
                                        theme,
                                        SharedString::from(format!("mem-save-{}", entry.id)),
                                        tr!("Salvar", "Save"),
                                        theme.fg,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            let next =
                                                this.memory_edit_input.read(cx).value().to_string();
                                            this.store.update(cx, |s, _| {
                                                s.update_memory(entry_id_save.clone(), next, true);
                                            });
                                            this.memory_edit_id = None;
                                            cx.notify();
                                        },
                                    )),
                                ),
                        )
                        .into_any_element();
                }
                // Clicar no texto edita; a lixeira aparece com o mouse na linha.
                div()
                    .id(SharedString::from(format!("mem-edit-{}", entry.id)))
                    .group(group.clone())
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py(px(6.))
                    .rounded(px(crate::theme::radius::MD))
                    .hover(|r| r.bg(rgb(theme.hover)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .child(entry.content.clone()),
                    )
                    .when(can_write, |row| {
                        row.cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.memory_edit_id = Some(entry_id_edit.clone());
                                let content = content_edit.clone();
                                this.memory_edit_input.update(cx, |input, cx| {
                                    input.set_value(content, window, cx);
                                    input.focus(window, cx);
                                });
                                cx.notify();
                            }))
                            .child(
                                hover_action(
                                    SharedString::from(format!("mem-del-{}", entry.id)),
                                    theme,
                                    "trash",
                                )
                                .invisible()
                                .group_hover(group, |b| b.visible())
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.store.update(cx, |s, _| {
                                            s.delete_memory(entry_id_del.clone());
                                        });
                                        cx.notify();
                                    },
                                )),
                            )
                    })
                    .into_any_element()
            })
            .collect()
    };

    let can_add_here = can_write && (scope == MemoryScope::Global || active_project.is_some());
    let problem = if !connected {
        Some(tr!(
            "Sem conexão com o daemon.",
            "No connection to the daemon."
        ))
    } else if !ui_privileged {
        Some(tr!(
            "Canal não autenticado — alteração de memória indisponível.",
            "Channel not authenticated — memory changes unavailable."
        ))
    } else {
        None
    };

    div()
        .id("memory-popover")
        .flex()
        .flex_col()
        .min_h_0()
        .gap_2()
        .child(
            div()
                .id("mem-context-toggle")
                .flex()
                .items_center()
                .justify_between()
                .px_2()
                .text_size(px(12.5))
                .child(tr!("Usar memória nas conversas", "Use memory in chats"))
                .child(switch_track(theme, memory_enabled))
                .tooltip(|window, cx| {
                    Tooltip::new(tr!(
                        "Inclui as memórias globais e as dos projetos citados com #. Segredos são bloqueados.",
                        "Includes global memory and memory from projects mentioned with #. Secrets are blocked."
                    ))
                    .build(window, cx)
                })
                .when(can_write, |el| {
                    el.cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.store.update(cx, |s, cx| {
                                s.set_memory_enabled(!memory_enabled, cx);
                            });
                        }))
                }),
        )
        .child(panel::segmented(theme, scopes))
        .children(problem.map(|text| {
            div()
                .px_2()
                .text_size(px(11.5))
                .text_color(rgb(theme.warn))
                .child(text)
        }))
        .when_some(memory_error, |el, err| {
            el.child(
                div()
                    .px_2()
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
                .max_h(px(220.))
                .overflow_y_scroll()
                .children(items),
        )
        .when(can_add_here, |el| {
            el.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .pl_1()
                    .pr_1()
                    .rounded(px(crate::theme::radius::LG))
                    .bg(rgb(theme.raise))
                    .child(div().flex_1().min_w_0().child(Input::new(input).appearance(false)))
                    .child(
                        panel::quiet(
                            theme,
                            "mem-add-confirm",
                            tr!("Salvar", "Save"),
                            theme.fg,
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| {
                                this.submit_new_memory(window, cx);
                            }),
                        ),
                    ),
            )
        })
        .into_any_element()
}
