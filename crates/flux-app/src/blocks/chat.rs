//! Conversa com um agente: o fio de turnos e o campo de mensagem.

use crate::components::{ButtonKind, button, spinner, tray};
use std::{
    collections::{HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    time::{Duration, Instant},
};

use flux_protocol::{
    AgentState, ChatAttachment, ChatCommand, ConfigOption, CredentialRequest, CredentialResponse,
    FollowupTask, OfficialPlugin, OrchestratorSpec, PluginInfo, Project, Provider, QuestionRequest,
    QuestionResponse, QueuedPrompt, SubagentInfo, SubagentStatus, Thread, WorktreeApprovalRequest,
    tr, trf,
};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::{
    highlighter::HighlightTheme,
    input::{Input, InputState, Textarea, TextareaState},
    text::{
        MarkdownNode, MarkdownParseContext, TextView, TextViewMotion, TextViewStyle, markdown_ast,
    },
    tooltip::Tooltip,
};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::shell::dictation::DictationView;
use crate::{
    blocks::{
        attachments, chips,
        credentials::{CredentialDraft, credential_card, resolved_credentials_summary},
        question::{QuestionDraft, answered_questions_summary, question_card},
        subagent::subagent_pills,
        turn_window::{SharedHeights, Slot},
    },
    components::{icon, icon_button, icon_button_colored, row},
    motion,
    shell::Shell,
    state::{Chat, Item, Store, Turn, format_compact_tokens},
    theme::{MONO_FONT, MONO_SIZE, Theme, resolved_font_family},
};

/// Chave do popover unificado de provedor + modelo.
pub(crate) const MODEL_POPOVER: &str = "__model__";
/// Mesmo seletor, aberto pelo painel compacto de um bot.
/// Chave do popover de permissões (escudo).
const MODE_POPOVER: &str = "__mode__";

pub fn provider_label(id: &str) -> String {
    match id {
        "claude" => "Claude Code".into(),
        "codex" => "Codex".into(),
        "antigravity" => "Antigravity".into(),
        "grok" => "Grok".into(),
        "opencode" => "OpenCode".into(),
        "pi" => "Pi".into(),
        "flux" => tr!("Flux experimental", "Flux experimental").into(),
        other => other.to_owned(),
    }
}

/// Formata um timestamp Unix (segundos) em `HH:MM` no fuso local.
fn format_clock(ts: Option<i64>) -> Option<String> {
    crate::clock::local(ts?, "%H:%M")
}

/// Nome de uma conta do Flux experimental.
pub(crate) fn flux_account(id: &str) -> &'static str {
    match id {
        "chatgpt" => "ChatGPT",
        "opencode" => "OpenCode",
        "opencode-go" => "OpenCode Go",
        "openkodo" => "OpenKodo",
        "openrouter" => "OpenRouter",
        "custom" => tr!("API própria", "Custom API"),
        _ => tr!("API OpenAI", "OpenAI API"),
    }
}

pub fn provider_icon(id: &str) -> &'static str {
    match id {
        "claude" => "claude",
        "codex" => "codex",
        "antigravity" => "antigravity",
        "grok" => "grok",
        "opencode" => "opencode",
        "pi" => "pi",
        _ => "agent",
    }
}

pub fn provider_display(p: &Provider) -> String {
    p.label.clone().unwrap_or_else(|| provider_label(&p.id))
}

pub fn provider_icon_for(p: &Provider) -> &'static str {
    provider_icon(p.base.as_deref().unwrap_or(&p.id))
}

/// Linhas de um diff desenhadas dentro da conversa.
const MAX_DIFF_LINES: usize = 300;

pub struct Composer {
    pub input: Entity<TextareaState>,
    scroll: ScrollHandle,
    seen: u64,
    pinned: bool,
    last_max_y: Pixels,
    /// Quanto da rolagem da roda ainda falta andar, e quando foi o último passo.
    glide: Pixels,
    glide_at: Option<Instant>,
    heights: SharedHeights,
    /// Pílulas de subagente surgindo ou saindo.
    pills: std::cell::RefCell<crate::blocks::subagent::PillTrail>,
    /// Ditado desta conversa, quando há algo a mostrar.
    pub(crate) dictation: Option<DictationView>,
    /// Trecho da conversa selecionado agora, que pode ser citado na mensagem.
    pub(crate) quote: Option<String>,
    _sent: Subscription,
}

impl Composer {
    pub fn new(input: Entity<TextareaState>, sent: Subscription) -> Self {
        Self {
            input,
            scroll: ScrollHandle::new(),
            seen: 0,
            pinned: true,
            last_max_y: px(0.),
            glide: px(0.),
            glide_at: None,
            heights: SharedHeights::default(),
            dictation: None,
            quote: None,
            pills: Default::default(),
            _sent: sent,
        }
    }

    #[cfg(test)]
    pub(crate) fn scroll_to_top(&self) {
        self.scroll.set_offset(point(px(0.), px(0.)));
    }

    #[cfg(test)]
    pub(crate) fn distance_to_bottom(&self) -> Pixels {
        self.scroll.max_offset().y + self.scroll.offset().y
    }

    pub fn is_pinned(&self) -> bool {
        self.pinned
    }

    /// Recebe um passo da roda do mouse, que vira movimento nos próximos quadros.
    /// `true` quando é preciso começar a pedir quadros.
    pub(crate) fn wheel(&mut self, delta: Pixels, now: Instant) -> bool {
        // Subir solta o fim na hora: os primeiros quadros andam pouco demais para isso.
        if delta > px(0.) {
            self.pinned = false;
        }
        // Inverter o sentido descarta o que faltava, em vez de brigar com ele.
        if (delta > px(0.)) != (self.glide > px(0.)) {
            self.glide = px(0.);
        }
        self.glide += delta;
        let start = self.glide_at.is_none();
        if start {
            self.glide_at = Some(now);
        }
        start
    }

    /// Anda a fração do caminho que cabe no tempo passado; `false` quando chegou.
    pub(crate) fn glide(&mut self, now: Instant) -> bool {
        let Some(last) = self.glide_at else {
            return false;
        };
        let elapsed = now.saturating_duration_since(last).as_secs_f32() * 1000.;
        let step = if self.glide.abs() <= px(0.5) {
            self.glide
        } else {
            self.glide * (1. - (-elapsed / motion::SCROLL_GLIDE_MS).exp())
        };
        let mut offset = self.scroll.offset();
        let wanted = offset.y + step;
        offset.y = wanted.min(px(0.)).max(-self.scroll.max_offset().y);
        self.scroll.set_offset(offset);
        // Bateu numa das pontas: não há o que acumular.
        self.glide = if offset.y == wanted {
            self.glide - step
        } else {
            px(0.)
        };
        let more = self.glide != px(0.);
        self.glide_at = more.then_some(now);
        more
    }

    pub fn jump_to_bottom(&mut self) {
        self.glide = px(0.);
        self.pinned = true;
        self.scroll.scroll_to_bottom();
    }

    /// Acompanha o final da conversa enquanto `pinned == true`.
    /// Só pausa se o usuário rolar manualmente para cima em relação ao máximo anterior.
    pub fn follow(&mut self, version: u64) {
        let max_y = self.scroll.max_offset().y;
        let current_y = -self.scroll.offset().y;
        if self.last_max_y > px(0.) {
            // Conteúdo que encolhe (markdown ainda sendo montado) arrasta a
            // posição sozinho: não é o usuário rolando para cima.
            if self.pinned && max_y >= self.last_max_y && current_y + px(56.) < self.last_max_y {
                self.pinned = false;
            } else if !self.pinned && max_y > px(0.) && current_y + px(28.) >= max_y {
                self.pinned = true;
            }
        }
        let grew = max_y > self.last_max_y;
        // Quem está no fim continua nele mesmo se o conteúdo crescer neste
        // quadro, sem depender de um próximo desenho.
        let at_end = current_y + px(1.) >= self.last_max_y;
        self.last_max_y = max_y;
        if self.pinned && (self.seen != version || grew || at_end) {
            self.scroll.scroll_to_bottom();
        }
        self.seen = version;
    }
}

/// Detecta o token `@<busca>`, `!<busca>`, `$<busca>` ou `#<busca>` que termina no cursor (posição em bytes).
pub fn active_mention(text: &str, cursor: usize) -> Option<(usize, &str)> {
    let head = text.get(..cursor)?;
    let at = head.rfind(['@', '!', '$', '#'])?;
    let sigil = head.as_bytes()[at];
    if matches!(sigil, b'@' | b'!' | b'#') && at > 0 && !head[..at].ends_with(char::is_whitespace) {
        return None;
    }
    let query = &head[at + 1..];
    if query.contains('\n')
        || (matches!(sigil, b'@' | b'!' | b'#') && query.chars().any(char::is_whitespace))
    {
        return None;
    }
    Some((at, query))
}

pub fn project_mention_candidates(query: &str, projects: &[Project]) -> Vec<MentionItem> {
    let query = query.trim().to_lowercase();
    projects
        .iter()
        .filter(|p| {
            query.is_empty()
                || p.name.to_lowercase().contains(&query)
                || p.id.to_lowercase().contains(&query)
                || p.root_path.to_lowercase().contains(&query)
        })
        .map(|p| MentionItem {
            group: "Projetos (#)",
            insert: flux_protocol::encode_project_mention(&flux_protocol::ProjectMention {
                id: p.id.clone(),
                name: p.name.clone(),
            }),
            title: format!("#{}", p.name),
            subtitle: p.root_path.clone(),
            badge: tr!("Projeto", "Project"),
            badge_kind: "project",
            icon: Some("folder"),
        })
        .collect()
}

pub fn plugin_mention_candidates(
    query: &str,
    plugins: &[PluginInfo],
    official: &[OfficialPlugin],
) -> Vec<MentionItem> {
    let query = query.trim().to_lowercase();
    plugins
        .iter()
        .filter(|p| !official.iter().any(|o| o.id == p.id))
        .filter(|p| p.name.to_lowercase().contains(&query) || p.id.to_lowercase().contains(&query))
        .map(|p| MentionItem {
            group: "Seus plugins",
            insert: flux_protocol::encode_plugin_mention(&flux_protocol::PluginMention {
                id: p.id.clone(),
                name: p.name.clone(),
                dir: p.dir.clone(),
            }),
            title: p.name.clone(),
            subtitle: format!(
                "{}{}",
                p.id,
                if p.state == flux_protocol::PluginState::Disabled {
                    tr!(" · Desativado", " · Disabled")
                } else {
                    ""
                }
            ),
            badge: "Plugin",
            badge_kind: "plugin",
            icon: Some("cube"),
        })
        .collect()
}

/// Item exibido no autocomplete `@` unificado (`Modelos`, `Comandos`, `Skills`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MentionItem {
    /// Grupo de exibição: `"Modelos"`, `"Comandos"` ou `"Skills"`.
    pub group: &'static str,
    /// Token inserido após `@` (sem o `@` inicial; ex.: `"claude/claude-sonnet-5-6"` ou `"plugin-flux"`).
    pub insert: String,
    /// Título principal exibido no popover (com `@`).
    pub title: String,
    /// Subtítulo curto (ex.: nome do modelo + efforts ou descrição do comando).
    pub subtitle: String,
    /// Rótulo curto da badge à direita.
    pub badge: &'static str,
    /// Chave semântica de cor da badge: `"model"`, `"flux"`, `"agent"` ou `"skill"`.
    pub badge_kind: &'static str,
    /// Ícone SVG original do provedor (ex.: `"claude"`, `"antigravity"`), quando aplicável.
    pub icon: Option<&'static str>,
}

/// Constrói a lista unificada de sugestões `@` (Modelos, Comandos e Skills) filtrada por `query`.
/// `!` chama um modelo (para um subagente); `@`, comandos e skills.
pub fn mention_items_for(
    sigil: Option<u8>,
    query: &str,
    providers: &[Provider],
    model_cache: &HashMap<String, Vec<ConfigOption>>,
    agent_commands: &[ChatCommand],
    skills: &[ChatCommand],
) -> Vec<MentionItem> {
    let models = sigil == Some(b'!');
    mention_candidates_unified(query, providers, model_cache, agent_commands, skills)
        .into_iter()
        .filter(|item| (item.badge_kind == "model") == models)
        .collect()
}

pub fn mention_candidates_unified(
    query: &str,
    providers: &[Provider],
    model_cache: &HashMap<String, Vec<ConfigOption>>,
    agent_commands: &[ChatCommand],
    skills: &[ChatCommand],
) -> Vec<MentionItem> {
    let q = query.trim().to_ascii_lowercase();
    let mut ranked_models: Vec<(u8, MentionItem)> = Vec::new();
    let mut seen_models = HashSet::new();

    for p in providers.iter().filter(|p| p.available) {
        let display = provider_display(p);
        let p_id_l = p.id.to_ascii_lowercase();
        let display_l = display.to_ascii_lowercase();
        let opts: &[ConfigOption] = if !p.config_options.is_empty() {
            &p.config_options
        } else {
            model_cache.get(&p.id).map_or(&[], Vec::as_slice)
        };
        let efforts: Vec<&str> = opts
            .iter()
            .filter(|o| {
                let id_l = o.id.to_ascii_lowercase();
                let cat_l = o.category.to_ascii_lowercase();
                cat_l == "thought_level"
                    || id_l.contains("effort")
                    || id_l.contains("thought")
                    || id_l.contains("reasoning")
            })
            .flat_map(|o| o.options.iter().map(|c| c.value.as_str()))
            .collect();
        let effort_suffix = if efforts.is_empty() {
            String::new()
        } else {
            format!(" · {}", efforts.join(", "))
        };
        let model_opt = opts
            .iter()
            .find(|o| o.category == "model" || o.id.eq_ignore_ascii_case("model"))
            .filter(|o| !o.options.is_empty());

        // Sempre emite o provedor direto (@<id>) para liberar CLIs instaladas com ou sem cache.
        if seen_models.insert(p_id_l.clone()) {
            let tier = if q.is_empty() || p_id_l.starts_with(&q) {
                Some(0)
            } else if display_l.starts_with(&q) {
                Some(1)
            } else if p_id_l.contains(&q) || display_l.contains(&q) {
                Some(3)
            } else {
                None
            };
            if let Some(tier) = tier {
                let subtitle = if model_opt.is_some() {
                    format!(
                        "{display} · {}{effort_suffix}",
                        tr!("modelo padrão", "default model")
                    )
                } else {
                    format!("{display} · {}", tr!("CLI instalada", "CLI installed"))
                };
                ranked_models.push((
                    tier,
                    MentionItem {
                        group: "Modelos",
                        title: format!("@{}", p.id),
                        subtitle,
                        badge: tr!("Modelo", "Model"),
                        badge_kind: "model",
                        icon: Some(provider_icon_for(p)),
                        insert: p.id.clone(),
                    },
                ));
            }
        }

        if let Some(opt) = model_opt {
            for choice in &opt.options {
                let insert = format!("{}/{}", p.id, choice.value);
                let dedup = insert.to_ascii_lowercase();
                if !seen_models.insert(dedup.clone()) {
                    continue;
                }
                let val_l = choice.value.to_ascii_lowercase();
                let name_l = choice.name.to_ascii_lowercase();
                let tier = if q.is_empty() || p_id_l.starts_with(&q) {
                    Some(0)
                } else if display_l.starts_with(&q) {
                    Some(1)
                } else if val_l.starts_with(&q) || name_l.starts_with(&q) {
                    Some(2)
                } else if p_id_l.contains(&q)
                    || display_l.contains(&q)
                    || val_l.contains(&q)
                    || name_l.contains(&q)
                    || dedup.contains(&q)
                {
                    Some(3)
                } else {
                    None
                };
                if let Some(tier) = tier {
                    ranked_models.push((
                        tier,
                        MentionItem {
                            group: "Modelos",
                            title: format!("@{insert}"),
                            subtitle: format!("{display} · {}{effort_suffix}", choice.name),
                            badge: tr!("Modelo", "Model"),
                            badge_kind: "model",
                            icon: Some(provider_icon_for(p)),
                            insert,
                        },
                    ));
                }
            }
        }
    }

    if !q.is_empty() {
        ranked_models.sort_by_key(|(tier, _)| *tier);
    }
    let mut models: Vec<MentionItem> = ranked_models.into_iter().map(|(_, item)| item).collect();

    let mut commands = Vec::new();
    let mut skills_out = Vec::new();
    for cmd in mention_candidates(query, agent_commands, skills) {
        let (group, badge, badge_kind) = match cmd.source.as_str() {
            "flux" => ("Comandos", "Flux", "flux"),
            "agent" => ("Comandos", tr!("Agente", "Agent"), "agent"),
            _ => ("Skills", "Skill", "skill"),
        };
        let item = MentionItem {
            group,
            title: cmd.name.clone(),
            subtitle: cmd.description,
            badge,
            badge_kind,
            icon: Some("cube"),
            insert: cmd.name,
        };
        if group == "Skills" {
            skills_out.push(item);
        } else {
            commands.push(item);
        }
    }

    models.extend(commands);
    models.extend(skills_out);
    if q.is_empty() {
        let mut flux_first = Vec::new();
        let mut rest = Vec::new();
        for item in models {
            if item.badge_kind == "flux" {
                flux_first.push(item);
            } else {
                rest.push(item);
            }
        }
        flux_first.extend(rest);
        return flux_first;
    }
    models
}

fn worktree_approval_card(
    req: &WorktreeApprovalRequest,
    ui_privileged: bool,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Stateful<Div> {
    let tid_reject = req.thread_id.clone();
    let rid_reject = req.request_id.clone();
    let tid_approve = req.thread_id.clone();
    let rid_approve = req.request_id.clone();
    let preview: String = req.prompt.chars().take(160).collect();

    let reject = button(
        SharedString::from(format!("wt-reject-{}", req.request_id)),
        theme,
        ButtonKind::Secondary,
        tr!("Recusar (aguardar turno)", "Decline (wait for turn)"),
    )
    .when(!ui_privileged, |b| b.opacity(0.5).cursor_default())
    .when(ui_privileged, |b| {
        b.on_click(cx.listener(move |this, _, _, cx| {
            this.store.update(cx, |s, cx| {
                s.approve_worktree(&tid_reject, &rid_reject, false, cx);
            });
        }))
    });
    let approve = button(
        SharedString::from(format!("wt-ok-{}", req.request_id)),
        theme,
        ButtonKind::Primary,
        tr!("Aprovar worktree", "Approve worktree"),
    )
    .when(!ui_privileged, |b| b.opacity(0.5).cursor_default())
    .when(ui_privileged, |b| {
        b.on_click(cx.listener(move |this, _, _, cx| {
            this.store.update(cx, |s, cx| {
                s.approve_worktree(&tid_approve, &rid_approve, true, cx);
            });
        }))
    });
    let title = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(12.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(theme.warn))
        .child(icon("branch", 14., theme.warn))
        .child(tr!("Aprovar worktree", "Approve worktree"));
    let body = div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .p(px(12.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(req.title.clone()),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.mut_))
                        .child(preview),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(6.))
                .child(reject)
                .child(approve),
        );

    div()
        .id(SharedString::from(format!("wt-approve-{}", req.request_id)))
        .mb(px(8.))
        .child(tray(theme, title, body))
}

/// Resumo compacto exibido na conversa original após uma tarefa temporária concluir e ser ocultada da sidebar.
fn completed_followups_summary(
    tasks: &[FollowupTask],
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Option<Div> {
    let completed: Vec<&FollowupTask> = tasks.iter().filter(|t| t.hidden).collect();
    if completed.is_empty() {
        return None;
    }
    let cards = completed.into_iter().map(|task| {
        let tid = task.thread_id.clone();
        let ok = task.status == "completed";
        let color = if ok { theme.ok } else { theme.bad };
        let summary = task.summary.clone().unwrap_or_else(|| {
            tr!("Tarefa temporária concluída.", "Temporary task completed.").into()
        });
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .px(px(12.))
            .py(px(9.))
            .rounded(px(crate::theme::radius::MD))
            .bg(rgb(theme.pane))
            .border_1()
            .border_color(rgb(theme.line))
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
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(color))
                            .child(icon(if ok { "check" } else { "x" }, 12., color))
                            .child(task.title.clone()),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("followup-history-{}", task.id)))
                            .px(px(8.))
                            .py(px(2.))
                            .rounded(px(crate::theme::radius::SM))
                            .bg(rgb(theme.raise))
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme.acc))
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(theme.hover)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.store
                                    .update(cx, |s, cx| s.open_followup_history(&tid, cx));
                            }))
                            .child(tr!("Ver histórico", "View history")),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.mut_))
                    .child(summary),
            )
    });
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .mb(px(8.))
            .children(cards),
    )
}

/// Rótulo legível do status de uma mensagem enfileirada.
pub fn queue_status_label(status: &str) -> &'static str {
    match status {
        "awaiting_approval" => {
            tr!(
                "Na fila · aguardando aprovação",
                "Queued · waiting for approval"
            )
        }
        "awaiting_response" => {
            tr!(
                "Na fila · aguardando resposta",
                "Queued · waiting for response"
            )
        }
        "sending" => tr!("Enviando ao agente…", "Sending to agent…"),
        "start_failed" => tr!(
            "Na fila · não foi possível iniciar",
            "Queued · could not start"
        ),
        _ => tr!(
            "Na fila · aguardando fim do turno",
            "Queued · waiting for turn to end"
        ),
    }
}

pub(crate) fn format_queued_preview(text: &str, projects: &[Project]) -> String {
    let labeled = flux_protocol::label_project_mentions_with(
        &flux_protocol::label_plugin_mentions(text),
        |pid| {
            projects
                .iter()
                .find(|p| p.id == pid)
                .map(|p| p.name.clone())
        },
    );
    labeled.trim().replace('\n', " ")
}

fn queued_prompts_strip(
    items: &[QueuedPrompt],
    thread_id: &str,
    projects: &[Project],
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Option<Div> {
    if items.is_empty() {
        return None;
    }
    let rows = items.iter().map(|item| {
        let tid = thread_id.to_owned();
        let qid = item.id.clone();
        let preview = format_queued_preview(&item.text, projects);
        let label = queue_status_label(&item.status);
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px(px(10.))
            .py(px(6.))
            .rounded(px(crate::theme::radius::MD))
            .bg(rgb(theme.pane))
            .border_1()
            .border_color(rgb(theme.line))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme.warn))
                            .child(label),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(theme.fg))
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(if preview.is_empty() {
                                tr!("(anexos)", "(attachments)").into()
                            } else {
                                preview
                            }),
                    ),
            )
            .child(
                div()
                    .id(SharedString::from(format!("dequeue-{}", item.id)))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(20.))
                    .rounded(px(crate::theme::radius::SM))
                    .text_color(rgb(theme.mut_))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(theme.hover)).text_color(rgb(theme.fg)))
                    .tooltip(|window, cx| {
                        Tooltip::new(tr!("Remover da fila", "Remove from queue")).build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.store
                            .update(cx, |s, cx| s.dequeue_prompt(&tid, &qid, cx));
                    }))
                    .child(icon("x", 12., theme.mut_)),
            )
    });
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .mb(px(6.))
            .children(rows),
    )
}

/// Mini-prompt inserido ao aceitar `@flux-orchestration` no composer.
pub fn orchestration_template() -> &'static str {
    tr!(
        "@flux-orchestration Quero criar um fluxo de orquestração:\n- Nome: \n- Planejador: \n- Executor de código: \n- Revisor: ",
        "@flux-orchestration I want to create an orchestration flow:\n- Name: \n- Planner: \n- Code executor: \n- Reviewer: "
    )
}

/// Comandos nativos `@` do Flux + comandos do agente ACP + skills instaladas, filtrados por `query`.
pub fn mention_candidates(
    query: &str,
    agent_commands: &[ChatCommand],
    skills: &[ChatCommand],
) -> Vec<ChatCommand> {
    let mut all = vec![
        ChatCommand {
            name: "plugin-flux".into(),
            description: tr!(
                "Criar ou editar um plugin do Flux (LPP v1)",
                "Create or edit a Flux plugin (LPP v1)"
            )
            .into(),
            source: "flux".into(),
        },
        ChatCommand {
            name: "flux-orchestration".into(),
            description: tr!(
                "Criar fluxo de orquestração personalizado",
                "Create a custom orchestration flow"
            )
            .into(),
            source: "flux".into(),
        },
        ChatCommand {
            name: "flux-browser".into(),
            description: tr!(
                "Abrir e usar páginas com o Navegador (plugin oficial)",
                "Open and use pages with the Browser (official plugin)"
            )
            .into(),
            source: "flux".into(),
        },
    ];
    for (name, description) in [
        (
            "computer",
            tr!(
                "Deixar o agente ver e controlar a sua tela",
                "Let the agent see and control your screen"
            ),
        ),
        (
            "reload",
            tr!(
                "Recarregar o Flux sem parar os agentes",
                "Reload Flux without stopping the agents"
            ),
        ),
        (
            "flux-browser chromium",
            tr!("Chromium · visualizar ao vivo", "Chromium · view live"),
        ),
        (
            "flux-browser obscura",
            tr!(
                "Obscura · usar em segundo plano",
                "Obscura · use in background"
            ),
        ),
    ] {
        all.push(ChatCommand {
            name: name.into(),
            description: description.into(),
            source: "flux".into(),
        });
    }
    let mut seen: HashSet<String> = all.iter().map(|cmd| cmd.name.clone()).collect();
    for cmd in agent_commands.iter().chain(skills.iter()) {
        let key = cmd.name.to_ascii_lowercase();
        if !key.is_empty() && seen.insert(key) {
            all.push(cmd.clone());
        }
    }
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return all;
    }
    let mut prefix = Vec::new();
    let mut contains = Vec::new();
    for cmd in all {
        let name = cmd.name.to_ascii_lowercase();
        let desc = cmd.description.to_ascii_lowercase();
        if name.starts_with(&q) {
            prefix.push(cmd);
        } else if name.contains(&q) || desc.contains(&q) {
            contains.push(cmd);
        }
    }
    prefix.extend(contains);
    prefix
}

/// Encontra intervalos de bytes de menções `@<provedor>/<modelo>` ou `@<comando>` válidas.
pub fn find_mention_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let valid_start = i == 0
                || text[..i].chars().next_back().is_some_and(|c| {
                    c.is_whitespace() || matches!(c, '(' | '[' | '{' | '"' | '\'')
                });
            if valid_start {
                let mut end = i + 1;
                while end < bytes.len() {
                    let b = bytes[end];
                    if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'/' | b'.' | b':') {
                        end += 1;
                    } else {
                        break;
                    }
                }
                while end > i + 1 && matches!(bytes[end - 1], b'.' | b':' | b'/') {
                    end -= 1;
                }
                if end > i + 1 && bytes[i + 1].is_ascii_alphanumeric() {
                    ranges.push(i..end);
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    ranges
}

/// Token `@` sob o cursor do composer; um chip pronto não reabre o seletor.
pub fn composer_mention(input: &TextareaState) -> Option<(usize, String)> {
    let cursor = input.cursor();
    if input.tokens().iter().any(|t| t.range().end == cursor) {
        return None;
    }
    let value = input.value().to_string();
    let (start, query) = active_mention(&value, cursor)?;
    if input
        .tokens()
        .iter()
        .any(|token| token.range().contains(&start))
    {
        return None;
    }
    Some((start, query.to_owned()))
}

/// Substitui `@<busca>` (ou `!<busca>`, que vira `@<modelo>`) a partir de `start` por `@<name> ` (ou o template completo de `@flux-orchestration`).
/// Troca o token `text[start..cursor]` pela escolha, preservando o restante.
/// Retorna o novo texto e a posição (em bytes) onde o cursor deve ficar.
pub fn apply_mention(text: &str, start: usize, cursor: usize, name: &str) -> (String, usize) {
    let prefix = text.get(..start).unwrap_or_default();
    let suffix = text.get(cursor..).unwrap_or_default();
    let mut next = if matches!(text.as_bytes().get(start), Some(b'$' | b'#')) {
        format!("{prefix}{name}")
    } else if name == "flux-orchestration" {
        format!("{prefix}{}", orchestration_template())
    } else {
        format!("{prefix}@{name}")
    };
    if name != "flux-orchestration" && !suffix.starts_with(char::is_whitespace) {
        next.push(' ');
    }
    let end = next.len();
    next.push_str(suffix);
    (next, end)
}

/// Índice do filho dentro do container rolável do `mention_popover` (inclui cabeçalhos de grupo).
pub fn mention_child_index(items: &[MentionItem], target_idx: usize) -> usize {
    let mut last_group: Option<&'static str> = None;
    let mut child_idx = 0usize;
    let clamped = target_idx.min(items.len().saturating_sub(1));
    for (idx, item) in items.iter().enumerate() {
        if last_group != Some(item.group) {
            child_idx += 1;
            last_group = Some(item.group);
        }
        if idx == clamped {
            return child_idx;
        }
        child_idx += 1;
    }
    child_idx
}

#[allow(clippy::too_many_arguments)]
pub fn chat(
    chat: &Chat,
    thread: &Thread,
    providers: &[Provider],
    orchestrators: &[OrchestratorSpec],
    active_orchestrator: Option<&str>,
    model_cache: &HashMap<String, Vec<ConfigOption>>,
    skills: &[ChatCommand],
    composer: &Composer,
    store: &Entity<Store>,
    open_turn: Option<&(String, u32)>,
    open_config: Option<&(String, String)>,
    config_opacity: f32,
    browse_provider: Option<&str>,
    browse_orchestrator: Option<&str>,
    config_anim: u64,
    model_search: &Entity<InputState>,
    open_thoughts: &HashSet<String>,
    open_activities: &HashSet<String>,
    resizing: bool,
    mention_idx: usize,
    mention_anim: u64,
    mention_scroll: &ScrollHandle,
    mention_dismissed: Option<&str>,
    animate_last_turn: Option<usize>,
    pending_question: Option<(&QuestionRequest, &QuestionDraft)>,
    answered_questions: &[QuestionResponse],
    answered_question_times: &HashMap<String, Instant>,
    pending_credential: Option<(&CredentialRequest, &CredentialDraft, bool)>,
    pending_vault_approval: Option<(&flux_protocol::VaultApprovalRequest, bool)>,
    resolved_credentials: &[(String, String, CredentialResponse)],
    pending_worktree: Option<&WorktreeApprovalRequest>,
    ui_privileged: bool,
    connected: bool,
    queued_prompts: &[QueuedPrompt],
    followups: &[FollowupTask],
    subagents: &[SubagentInfo],
    diff_card_expanded: Option<AnyElement>,
    env_picker: Option<AnyElement>,
    draft_attachments: &[ChatAttachment],
    font_family: &str,
    font_size: f32,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Div {
    let busy = matches!(
        thread.state,
        AgentState::Working | AgentState::WaitingApproval
    );
    let last = chat.turns.len().saturating_sub(1);
    let known = chips::Known::new(
        providers,
        &chat.commands,
        skills,
        &store.read(cx).plugins,
        &store.read(cx).projects,
    );
    let numbers: Vec<u32> = chat.turns.iter().map(|t| t.number).collect();
    let float = crate::blocks::plan::steps_float(
        chat,
        &thread.id,
        composer.scroll.bounds().size.width,
        diff_card_expanded.is_some(),
        cfg!(test) || cx.reduce_motion(),
        store,
        theme,
    );
    // A conversa e o campo cedem juntos o lado direito ao painel.
    let shift = float.as_ref().map_or(px(0.), |f| f.shift);
    let resizing = resizing || float.as_ref().is_some_and(|f| f.moving);
    let mut float_el = float.map(|f| f.element);
    // Com o cartão de alterações aberto, as etapas ficam abaixo dele, na mesma coluna.
    let docked_el = diff_card_expanded
        .is_some()
        .then(|| float_el.take())
        .flatten();
    let style = {
        let mut hasher = DefaultHasher::new();
        (font_family, font_size.to_bits()).hash(&mut hasher);
        hasher.finish()
    };
    let slots = composer.heights.borrow_mut().plan(
        style,
        &numbers,
        (!composer.pinned).then(|| -composer.scroll.offset().y),
        composer.scroll.bounds().size.height,
    );
    let turns: Vec<Div> = chat
        .turns
        .iter()
        .zip(slots)
        .enumerate()
        .map(|(at, (turn, slot))| {
            let open = open_turn.is_some_and(|(id, n)| *id == thread.id && *n == turn.number);
            let min_height = match slot {
                Slot::Skip(height) if at != last && !turn.running && !open => {
                    return div().flex_none().w_full().h(height);
                }
                Slot::Near(height) => Some(height),
                _ => None,
            };
            turn_row(
                turn,
                at,
                animate_last_turn == Some(at),
                thread,
                &known,
                store,
                open,
                at == last,
                busy,
                open_thoughts,
                open_activities,
                subagents,
                font_family,
                font_size,
                theme,
                cx,
            )
            .when_some(min_height, |row, height| row.min_h(height))
        })
        .collect();
    let heights = composer.heights.clone();

    let popover = open_config
        .filter(|(id, _)| *id == thread.id)
        .map(|(_, kind)| {
            if kind == MODE_POPOVER {
                return mode_popover(thread, config_anim, store, theme, cx);
            }
            thread_model_popover(
                chat,
                thread,
                providers,
                orchestrators,
                active_orchestrator,
                model_cache,
                browse_provider,
                browse_orchestrator,
                config_anim,
                model_search,
                store,
                theme,
                cx,
            )
        });

    let mention_pop = if popover.is_none() {
        let current = composer.input.read(cx).value().to_string();
        if mention_dismissed != Some(current.as_str())
            && let Some((start, query)) = composer_mention(composer.input.read(cx))
        {
            let sigil = current.as_bytes().get(start).copied();
            let items = if sigil == Some(b'$') {
                plugin_mention_candidates(&query, &store.read(cx).plugins, &store.read(cx).official)
            } else if sigil == Some(b'#') {
                project_mention_candidates(&query, &store.read(cx).projects)
            } else {
                mention_items_for(
                    sigil,
                    &query,
                    providers,
                    model_cache,
                    &chat.commands,
                    skills,
                )
            };
            if !items.is_empty() || matches!(sigil, Some(b'$' | b'#')) {
                Some(mention_popover(
                    &thread.id,
                    start,
                    sigil,
                    items,
                    mention_idx,
                    mention_anim,
                    mention_scroll,
                    theme,
                    cx,
                ))
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    let jump_btn = (!composer.is_pinned()).then(|| {
        let tid = thread.id.clone();
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(96.))
            .flex()
            .justify_center()
            .child(
                div()
                    .id(SharedString::from(format!("jump-bottom-{}", thread.id)))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(12.))
                    .py(px(5.))
                    .rounded_full()
                    .bg(rgb(theme.pane))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .shadow_md()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme.fg))
                    .cursor_pointer()
                    .hover(|b| b.bg(rgb(theme.hover)))
                    .active(|b| b.opacity(0.8))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.jump_chat_to_bottom(&tid, cx);
                    }))
                    .child(tr!("↓ Ir para o final", "↓ Jump to bottom")),
            )
    });

    let quote_el = composer.quote.is_some().then(|| {
        let thread = thread.id.clone();
        div().flex().justify_end().mb(px(6.)).child(
            crate::components::button(
                "quote-selection",
                theme,
                crate::components::ButtonKind::Secondary,
                tr!("Citar seleção", "Quote selection"),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.quote_selection(&thread, window, cx);
            })),
        )
    });
    let question_el = pending_question.map(|(req, draft)| question_card(req, draft, theme, cx));
    // Clonado: o cartão precisa do `cx` livre para ligar o botão.
    let computer = &store.read(cx).computer;
    let computer = crate::state::computer::ComputerState {
        control: computer.control.clone(),
        waiting: computer.waiting.clone(),
    };
    let computer_el = crate::blocks::computer::computer_card(&computer, &thread.id, theme, cx);
    let answered_el = answered_questions_summary(
        answered_questions,
        answered_question_times,
        Instant::now(),
        theme,
    );
    let now_secs = crate::clock::now();
    let credential_el = pending_credential.map(|(req, draft, authorized_ready)| {
        credential_card(req, draft, authorized_ready, now_secs, theme, cx)
    });
    let vault_approval_el = pending_vault_approval.map(|(req, authorized_ready)| {
        crate::blocks::vault::vault_approval_card(req, authorized_ready, now_secs, theme, cx)
    });
    let resolved_creds_el = resolved_credentials_summary(resolved_credentials, theme);
    let worktree_el =
        pending_worktree.map(|req| worktree_approval_card(req, ui_privileged, theme, cx));
    let unpriv_notice = (connected && !ui_privileged).then(|| {
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .mb(px(6.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(crate::theme::radius::MD))
            .bg(rgb(theme.pane))
            .border_1()
            .border_color(rgb(theme.warn))
            .text_size(px(11.))
            .text_color(rgb(theme.warn))
            .child(icon("shield", 12., theme.warn))
            .child(tr!(
                "Canal privado da UI indisponível — reinicie o Flux para habilitar credenciais e aprovação de worktree.",
                "Private UI channel unavailable — restart Flux to enable credentials and worktree approval."
            ))
    });
    let workspace = store
        .read(cx)
        .workspaces
        .iter()
        .find(|w| w.id == thread.workspace_id)
        .cloned();
    // Bots não trabalham numa branch: sem o chip de ambiente.
    let is_bot = {
        let s = store.read(cx);
        s.assistant_thread_id.as_ref() == Some(&thread.id)
            || s.bot_threads.iter().any(|bot| bot.id == thread.id)
    };
    let env_el = workspace.filter(|_| !is_bot).and_then(|w| {
        let agent = store.read(cx).agent_places.get(&thread.id).cloned();
        crate::blocks::env_card::env_chip(&w, agent.as_ref(), env_picker, theme, cx)
    });
    let projects_for_queue = store.read(cx).projects.clone();
    let queue_el = queued_prompts_strip(queued_prompts, &thread.id, &projects_for_queue, theme, cx);
    let followups_el = completed_followups_summary(followups, theme, cx);
    let empty_hint = chat.turns.is_empty().then(|| {
        div()
            .flex()
            .justify_center()
            .pt(px(96.))
            .text_size(px(15.))
            .text_color(rgb(theme.mut_))
            .child(tr!("Descreva a tarefa abaixo.", "Describe the task below."))
    });
    let drop_tid = thread.id.clone();
    let chat_col = div()
        .id(SharedString::from(format!("chat-drop-{}", thread.id)))
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .rounded(px(crate::theme::radius::LG))
        .border_1()
        .border_color(rgba(0x00000000))
        .drag_over::<ExternalPaths>(move |style, _, _, _| {
            style
                .border_color(rgb(theme.acc))
                .bg(rgba((theme.acc << 8) | 0x10))
        })
        .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
            this.attach_paths(&drop_tid, paths.paths(), window, cx);
        }))
        .child(
            div()
                .id(SharedString::from(format!("chat-{}", thread.id)))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&composer.scroll)
                .pr(shift)
                .on_mouse_up(MouseButton::Left, {
                    let thread = thread.id.clone();
                    cx.listener(move |this, _, window, cx| {
                        this.note_selection(thread.clone(), window, cx);
                    })
                })
                .child(
                    // A margem fica aqui dentro para a roda ser tratada antes da rolagem.
                    div()
                        .px_5()
                        .py_4()
                        .on_scroll(cx.listener({
                            let thread = thread.id.clone();
                            move |this, event: &ScrollEvent, window, cx| {
                                this.scroll_chat(&thread, event, window, cx);
                            }
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .w_full()
                                .max_w(px(680.))
                                .mx_auto()
                                .on_children_prepainted(move |bounds, _, _| {
                                    let Some(width) = bounds.first().map(|b| b.size.width) else {
                                        return;
                                    };
                                    let drawn = numbers
                                        .iter()
                                        .zip(&bounds)
                                        .map(|(number, b)| (*number, b.size.height))
                                        .collect();
                                    heights.borrow_mut().record(width, drawn, resizing);
                                })
                                .children(turns)
                                .children(empty_hint),
                        )
                        // Resumos na mesma coluna do campo de mensagem.
                        .child(
                            div()
                                .debug_selector(|| "chat-summaries".to_owned())
                                .flex_none()
                                .w_full()
                                .max_w(px(720.))
                                .mx_auto()
                                .px_5()
                                .children(answered_el)
                                .children(resolved_creds_el)
                                .children(followups_el),
                        ),
                ),
        )
        // Depois da conversa, para ficar por cima dela.
        .children(float_el)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .w_full()
                .pr(shift)
                .child(
                    div()
                        .relative()
                        .flex_none()
                        .w_full()
                        .max_w(px(720.))
                        .mx_auto()
                        .px_5()
                        .pb_3()
                        .children(subagent_pills(
                            thread,
                            chat,
                            subagents,
                            &composer.pills,
                            theme,
                            cx,
                        ))
                        .children(jump_btn)
                        .children(unpriv_notice)
                        .children(quote_el)
                        .children(crate::blocks::pins::pins_card(chat, &thread.id, theme, cx))
                        .children(crate::shell::github_review_cards(
                            store, &thread.id, theme, cx,
                        ))
                        .children(computer_el)
                        .children(question_el)
                        .children(worktree_el)
                        .children(credential_el)
                        .children(vault_approval_el)
                        .children(queue_el)
                        // O menu de `@` se prende ao topo da caixa, qualquer que seja a altura dela.
                        .child(
                            div()
                                .relative()
                                .debug_selector(|| "composer-box".into())
                                .child(composer_bar(
                                    chat,
                                    thread,
                                    orchestrators.iter().find(|o| {
                                        active_orchestrator == Some(o.id.as_str())
                                            && o.error.is_none()
                                    }),
                                    composer,
                                    draft_attachments,
                                    store,
                                    busy,
                                    open_config,
                                    theme,
                                    cx,
                                ))
                                .children(mention_pop),
                        )
                        .children(env_el)
                        .children(popover.map(|p| {
                            crate::shell::exit::fading(p.into_any_element(), config_opacity)
                        })),
                ),
        );

    let mut root = div()
        .relative()
        .flex()
        .flex_row()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .child(chat_col);

    // Com o card aberto a coluna ocupa espaço, e a conversa acompanha a animação dele.
    if let Some(card) = diff_card_expanded {
        root = root.child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .items_end()
                // No mesmo canto em que o painel de etapas fica sozinho.
                .pt(px(crate::blocks::plan::TOP))
                .pr(px(crate::blocks::plan::MARGIN))
                .gap_2()
                .child(card)
                .children(docked_el),
        );
    }
    root
}

fn mention_group_label(group: &'static str) -> &'static str {
    match group {
        "Modelos" => tr!("Modelos", "Models"),
        "Comandos" => tr!("Comandos", "Commands"),
        "Projetos (#)" => tr!("Projetos (#)", "Projects (#)"),
        "Seus plugins" => tr!("Seus plugins", "Your plugins"),
        "Skills" => tr!("Skills", "Skills"),
        other => other,
    }
}

#[allow(clippy::too_many_arguments)]
fn mention_popover(
    thread_id: &str,
    start: usize,
    sigil: Option<u8>,
    items: Vec<MentionItem>,
    selected: usize,
    mention_anim: u64,
    mention_scroll: &ScrollHandle,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnimationElement<Stateful<Div>> {
    let active = selected.min(items.len().saturating_sub(1));
    let mut rows: Vec<AnyElement> = Vec::new();
    if items.is_empty() {
        let empty = if sigil == Some(b'#') {
            tr!("Nenhum projeto adicionado", "No projects added")
        } else {
            tr!("Nenhum plugin encontrado", "No plugins found")
        };
        rows.push(
            div()
                .px_3()
                .py_2()
                .text_size(px(12.))
                .text_color(rgb(theme.mut_))
                .child(empty)
                .into_any_element(),
        );
    }
    let mut last_group: Option<&'static str> = None;
    for (idx, item) in items.into_iter().enumerate() {
        if last_group != Some(item.group) {
            rows.push(
                div()
                    .px_3()
                    .pt(px(if last_group.is_some() { 6. } else { 2. }))
                    .pb(px(2.))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme.mut_))
                    .child(mention_group_label(item.group))
                    .into_any_element(),
            );
            last_group = Some(item.group);
        }
        let tid = thread_id.to_owned();
        let insert = item.insert.clone();
        let badge_color = match item.badge_kind {
            "model" => theme.acc,
            "flux" => theme.acc,
            "project" => theme.acc,
            "agent" => theme.ok,
            _ => theme.mut_,
        };
        let is_active = idx == active;
        let is_accent = matches!(item.group, "Modelos" | "Projetos (#)");
        let title_color = if is_accent { theme.acc } else { theme.fg };
        let icon_color = if is_accent { theme.acc } else { theme.skill };
        rows.push(
            div()
                .id(SharedString::from(format!("mention-{thread_id}-{idx}")))
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .px_3()
                .py(px(7.))
                .rounded(px(crate::theme::radius::MD))
                .cursor_pointer()
                .when(is_active, |r| r.bg(rgb(theme.hover)))
                .hover(|r| r.bg(rgb(theme.hover)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.apply_mention_choice(&tid, start, &insert, window, cx);
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .when_some(item.icon, |r, icon_name| {
                            r.child(div().flex_none().child(icon(icon_name, 14., icon_color)))
                        })
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(1.))
                                .child(
                                    div()
                                        .font_family(MONO_FONT)
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(title_color))
                                        .child(item.title.trim_start_matches('@').to_owned()),
                                )
                                .when(!item.subtitle.is_empty(), |col| {
                                    col.child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(rgb(theme.mut_))
                                            .truncate()
                                            .child(item.subtitle),
                                    )
                                }),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(crate::theme::radius::SM))
                        .bg(rgb(theme.raise))
                        .text_size(px(10.))
                        .text_color(rgb(badge_color))
                        .child(item.badge),
                )
                .into_any_element(),
        );
    }

    div()
        .id(SharedString::from(format!("mention-pop-{thread_id}")))
        .absolute()
        .debug_selector(|| "mention-menu".into())
        .left_0()
        .right_0()
        .bottom_full()
        .occlude()
        .max_h(px(260.))
        .overflow_y_scroll()
        .track_scroll(mention_scroll)
        .p(px(6.))
        .rounded(px(crate::theme::radius::XL))
        .bg(rgb(theme.pane))
        .border_1()
        .border_color(rgb(theme.line))
        .shadow_lg()
        .flex()
        .flex_col()
        .gap(px(2.))
        .children(rows)
        .with_animation(
            SharedString::from(format!("mention-pop-anim-{thread_id}-{mention_anim}")),
            motion::gentle(motion::POPOVER_MS),
            // Sobe devagar até a folga acima da caixa, sem salto no começo.
            |el, delta| el.mb(px(10.0 * delta - 6.0 * (1.0 - delta))).opacity(delta),
        )
}

/// Onda, tempo e avisos do ditado, acima dos botões do composer.
pub(crate) fn dictation_pill(view: &DictationView, theme: Theme) -> Div {
    let row = div()
        .flex()
        .items_center()
        .gap_2()
        .h(px(24.))
        .px_2()
        .text_size(px(11.5))
        .text_color(rgb(theme.mut_));
    match view {
        DictationView::Recording { wave, seconds } => row
            .child(div().size(px(7.)).rounded_full().bg(rgb(theme.bad)))
            .child(
                AnyView::from(wave.clone()).cached(
                    StyleRefinement::default()
                        .flex_none()
                        .w(px(crate::speech::LEVELS as f32 * 4.))
                        .h(px(20.)),
                ),
            )
            .child(format!("{}:{:02}", seconds / 60, seconds % 60))
            .child(tr!("Esc descarta", "Esc discards")),
        DictationView::Downloading(model, percent) => row.child(trf!(
            "Baixando {} ({} MB)… {}%",
            "Downloading {} ({} MB)… {}%",
            model.name(),
            model.megabytes(),
            percent
        )),
        DictationView::Transcribing => row.child(tr!("Transcrevendo…", "Transcribing…")),
        DictationView::Message(message) => row.child(message.clone()),
    }
}

/// Botão de provedor + modelo + effort; `kind` diz qual superfície abre o seletor.
#[allow(clippy::too_many_arguments)]
pub(crate) fn model_button(
    chat: &Chat,
    thread: &Thread,
    active_orch: Option<&OrchestratorSpec>,
    store: &Entity<Store>,
    open_config: Option<&(String, String)>,
    kind: &'static str,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Stateful<Div> {
    // Botão único e limpo de provedor + modelo + effort (abre o seletor em 2 colunas).
    let model_opt = chat.config_options.iter().find(|o| o.category == "model");
    let effort_opt = chat
        .config_options
        .iter()
        .find(|o| o.category == "thought_level");
    // No Flux experimental o nome de cada modelo já diz de que conta ele é.
    let provider_name = provider_label(&thread.provider_id);
    let model_name = model_opt.and_then(|opt| {
        opt.options
            .iter()
            .find(|c| c.value == opt.current)
            .map(|c| c.name.clone())
            .or_else(|| Some(opt.current.clone()))
            // Sem escolha ainda (Flux experimental não tem modelo padrão).
            .map(|name| match name.is_empty() {
                true => tr!("escolha o modelo", "pick a model").to_owned(),
                false => name,
            })
    });
    let effort_name = effort_opt.and_then(|opt| {
        opt.options
            .iter()
            .find(|c| c.value == opt.current)
            .map(|c| c.name.clone())
            .or_else(|| Some(opt.current.clone()))
    });
    let summary = if let Some(spec) = active_orch {
        format!("Flux Orchestration / {}", spec.name)
    } else {
        match (&model_name, &effort_name) {
            (Some(model), Some(effort)) => format!("{provider_name}  ·  {model}  ·  {effort}"),
            (Some(model), None) => format!("{provider_name}  ·  {model}"),
            (None, _) => provider_name.clone(),
        }
    };
    let model_tip: SharedString = summary.clone().into();
    let model_active = open_config.is_some_and(|(t, k)| *t == thread.id && k == kind);
    let model_key = (thread.id.clone(), kind.to_owned());
    let current_provider = thread.provider_id.clone();
    let current_orch_id = active_orch.map(|o| o.id.clone());
    let orch_store = store.clone();
    div()
        .id(SharedString::from(format!("cfg-model-{}", thread.id)))
        .flex()
        .min_w_0()
        .items_center()
        .gap(px(6.))
        .h(px(26.))
        .max_w(px(360.))
        .px(px(8.))
        .rounded(px(crate::theme::radius::MD))
        .text_size(px(11.5))
        .text_color(rgb(if model_active { theme.fg } else { theme.mut_ }))
        .cursor_pointer()
        .when(model_active, |b| b.bg(rgb(theme.hover)))
        .hover(|b| b.bg(rgb(theme.hover)).text_color(rgb(theme.fg)))
        .tooltip(move |window, cx| Tooltip::new(model_tip.clone()).build(window, cx))
        .on_click(cx.listener(move |this, _, window, cx| {
            let just_closed = this
                .config_closed_at
                .is_some_and(|t| t.elapsed() < Duration::from_millis(180));
            let opening = !just_closed && this.open_config.as_ref() != Some(&model_key);
            this.config_closed_at = None;
            this.open_config = opening.then(|| model_key.clone());
            if opening {
                // O perfil pode ter sido criado pelo agente depois da conexão.
                orch_store.update(cx, |s, _| s.refresh_orchestrators());
                if let Some(oid) = current_orch_id.clone() {
                    this.browse_orchestrator = Some(oid);
                    this.browse_provider = None;
                } else {
                    this.browse_orchestrator = None;
                    this.browse_provider = Some(current_provider.clone());
                }
                this.config_anim += 1;
                this.model_search.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.focus(window, cx);
                });
            }
            cx.notify();
        }))
        .child(div().flex_none().child(if active_orch.is_some() {
            div()
                .size(px(7.))
                .rounded_full()
                .bg(rgb(theme.fg))
                .into_any_element()
        } else {
            icon(provider_icon(&thread.provider_id), 13., theme.mut_).into_any_element()
        }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(summary),
        )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn thread_model_popover(
    chat: &Chat,
    thread: &Thread,
    providers: &[Provider],
    orchestrators: &[OrchestratorSpec],
    active_orchestrator: Option<&str>,
    model_cache: &HashMap<String, Vec<ConfigOption>>,
    browse_provider: Option<&str>,
    browse_orchestrator: Option<&str>,
    config_anim: u64,
    model_search: &Entity<InputState>,
    store: &Entity<Store>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let viewing = browse_provider.unwrap_or(&thread.provider_id);
    let own = viewing == thread.provider_id;
    let has_model = |o: &[ConfigOption]| o.iter().any(|o| o.category == "model");
    let cached = model_cache.get(viewing).map_or(&[][..], Vec::as_slice);
    // A conversa pode ser de antes de a conta ser ligada: aí vale a lista nova.
    let options: &[ConfigOption] = if own
        && !chat.config_options.is_empty()
        && (has_model(&chat.config_options) || !has_model(cached))
    {
        &chat.config_options
    } else {
        cached
    };
    model_popover(
        thread,
        viewing,
        providers,
        orchestrators,
        active_orchestrator,
        browse_orchestrator,
        options.iter().find(|o| o.category == "model"),
        options.iter().find(|o| o.category == "thought_level"),
        matches!(
            thread.state,
            AgentState::Working | AgentState::WaitingApproval
        ),
        config_anim,
        model_search,
        store,
        theme,
        cx,
    )
}

#[allow(clippy::too_many_arguments)]
fn composer_bar(
    chat: &Chat,
    thread: &Thread,
    active_orch: Option<&OrchestratorSpec>,
    composer: &Composer,
    draft_attachments: &[ChatAttachment],
    store: &Entity<Store>,
    busy: bool,
    open_config: Option<&(String, String)>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Div {
    let (tip, color) = match thread.mode.as_str() {
        "auto_edit" => (
            tr!("Permissão: auto-editar", "Permission: auto-edit"),
            theme.acc,
        ),
        "autonomous" => (
            tr!("Permissão: autônomo", "Permission: autonomous"),
            theme.warn,
        ),
        _ => (tr!("Permissão: perguntar", "Permission: ask"), theme.mut_),
    };
    let mode_active = open_config.is_some_and(|(t, k)| *t == thread.id && k == MODE_POPOVER);
    let mode_key = (thread.id.clone(), MODE_POPOVER.to_owned());
    let mode = icon_button_colored(
        SharedString::from(format!("mode-{}", thread.id)),
        theme,
        "shield",
        color,
        tip,
    )
    .when(mode_active, |b| b.bg(rgb(theme.hover)))
    .on_click(cx.listener(move |this, _, _, cx| {
        let just_closed = this
            .config_closed_at
            .is_some_and(|t| t.elapsed() < Duration::from_millis(180));
        let opening = !just_closed && this.open_config.as_ref() != Some(&mode_key);
        this.config_closed_at = None;
        this.open_config = opening.then(|| mode_key.clone());
        if opening {
            this.config_anim += 1;
        }
        cx.notify();
    }));

    let model_btn = model_button(
        chat,
        thread,
        active_orch,
        store,
        open_config,
        MODEL_POPOVER,
        theme,
        cx,
    );

    let id = thread.id.clone();
    let action = if busy {
        let stop_store = store.clone();
        div()
            .id(SharedString::from(format!("stop-{}", thread.id)))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(28.))
            .rounded_full()
            .bg(rgb(theme.hover))
            .border_1()
            .border_color(rgb(theme.line))
            .cursor_pointer()
            .hover(|b| b.border_color(rgb(theme.bad)).bg(rgb(theme.pane)))
            .tooltip(|window, cx| {
                Tooltip::new(tr!("Parar geração", "Stop generation")).build(window, cx)
            })
            .on_click(move |_, _, cx| stop_store.update(cx, |s, _| s.cancel(&id)))
            .child(icon("stop", 11., theme.bad))
    } else {
        icon_button(
            SharedString::from(format!("send-{}", thread.id)),
            theme,
            "up",
            tr!("Enviar  Enter", "Send  Enter"),
        )
        .on_click(cx.listener(move |this, _, window, cx| this.send(&id, window, cx)))
    };

    let context_meter = (chat.context_size > 0).then(|| {
        let used_pct =
            ((chat.context_used as f32 / chat.context_size as f32) * 100.0).clamp(0.0, 100.0);
        let remaining_pct = (100.0 - used_pct).clamp(0.0, 100.0);
        let bar_color = if remaining_pct <= 10.0 {
            theme.bad
        } else if remaining_pct <= 20.0 {
            theme.warn
        } else {
            theme.acc
        };
        let label = format!(
            "{}/{}",
            format_compact_tokens(chat.context_used),
            format_compact_tokens(chat.context_size)
        );
        let mut tip_text = trf!(
            "Contexto: {} / {} ({:.0}% restante)",
            "Context: {} / {} ({:.0}% remaining)",
            format_compact_tokens(chat.context_used),
            format_compact_tokens(chat.context_size),
            remaining_pct
        );
        if let Some(cost) = chat.context_cost_usd {
            tip_text.push_str(&format!(" · ${cost:.2}"));
        }
        let tip: SharedString = tip_text.into();
        div()
            .id(SharedString::from(format!("ctx-meter-{}", thread.id)))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .h(px(26.))
            .px(px(8.))
            .rounded(px(crate::theme::radius::MD))
            .text_size(px(11.))
            .text_color(rgb(theme.mut_))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(
                div()
                    .w(px(28.))
                    .h(px(5.))
                    .rounded_full()
                    .bg(rgb(theme.line))
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(relative((remaining_pct / 100.0).clamp(0.0, 1.0)))
                            .rounded_full()
                            .bg(rgb(bar_color)),
                    ),
            )
            .child(label)
    });

    let attach_tid = thread.id.clone();
    let attach_btn = icon_button(
        SharedString::from(format!("attach-{}", thread.id)),
        theme,
        "paperclip",
        tr!("Anexar imagens ou arquivos", "Attach images or files"),
    )
    .on_click(cx.listener(move |this, _, window, cx| {
        this.prompt_attach_files(&attach_tid, window, cx);
    }));

    let draft_strip = attachments::attachment_strip(draft_attachments, &thread.id, true, theme, cx);
    let token_input = composer.input.clone();
    let unavailable: Vec<String> = flux_protocol::plugin_mentions(&composer.input.read(cx).value())
        .into_iter()
        .filter_map(|(_, plugin)| {
            (!std::path::Path::new(&plugin.dir).is_dir()).then_some(plugin.name)
        })
        .collect();

    let mic_tid = thread.id.clone();
    let recording = matches!(composer.dictation, Some(DictationView::Recording { .. }));
    let mic_btn = icon_button_colored(
        SharedString::from(format!("mic-{}", thread.id)),
        theme,
        if recording { "stop" } else { "mic" },
        if recording { theme.bad } else { theme.mut_ },
        if recording {
            tr!(
                "Parar e transcrever  Ctrl+Shift+M · Esc descarta",
                "Stop and transcribe  Ctrl+Shift+M · Esc discards"
            )
        } else {
            tr!("Ditar  Ctrl+Shift+M", "Dictate  Ctrl+Shift+M")
        },
    )
    .on_click(cx.listener(move |this, _, window, cx| {
        this.toggle_dictation(&mic_tid, window, cx);
    }));
    // A linha do ditado surge com um fade curto; a chave não muda enquanto ela existe.
    let voice = composer.dictation.as_ref().map(|view| {
        dictation_pill(view, theme).with_animation(
            SharedString::from(format!("dictation-{}", thread.id)),
            motion::anim(motion::CLOSE_MS),
            |el, delta| el.opacity(delta),
        )
    });

    div()
        .flex()
        .flex_col()
        .flex_none()
        .gap(px(4.))
        .p(px(8.))
        .rounded(px(crate::theme::radius::XL))
        .bg(rgb(theme.raise))
        .border_1()
        .border_color(rgb(theme.line))
        .shadow(crate::theme::lift())
        .children(draft_strip)
        .when(!unavailable.is_empty(), |el| {
            el.child(
                div()
                    .px_2()
                    .text_size(px(11.))
                    .text_color(rgb(theme.warn))
                    .child(trf!(
                        "Caminho inacessível: {}. Você ainda pode enviar.",
                        "Inaccessible path: {}. You can still send.",
                        unavailable.join(", ")
                    )),
            )
        })
        .child(
            div().w_full().min_w_0().child(
                Textarea::new(&composer.input)
                    .token(move |context, _, _| chips::editor_chip(context, theme))
                    .on_token_click(move |event, window, cx| {
                        chips::remove_plugin_on_click(event, &token_input, window, cx)
                    })
                    .appearance(false)
                    .bordered(false),
            ),
        )
        .children(voice)
        .child(
            div()
                .flex()
                .w_full()
                .min_w_0()
                .items_center()
                .gap_1()
                .child(attach_btn)
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .items_center()
                        .child(model_btn),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_1()
                        .children(context_meter)
                        .child(mic_btn)
                        .child(mode)
                        .child(action),
                ),
        )
}

/// Seletor em 2 colunas com tamanho fixo e animação fluida:
/// esquerda navega entre as CLIs (0ms, sem reiniciar a sessão); direita busca/escolhe modelo + effort.
#[allow(clippy::too_many_arguments)]
fn short_model_label(model: Option<&str>, effort: Option<&str>) -> String {
    let m = model
        .map(|s| s.rsplit('/').next().unwrap_or(s))
        .unwrap_or(tr!("padrão", "default"));
    match effort {
        Some(e) if !e.is_empty() => format!("{m} · {e}"),
        _ => m.to_owned(),
    }
}

#[allow(clippy::too_many_arguments)]
fn model_popover(
    thread: &Thread,
    viewing: &str,
    providers: &[Provider],
    orchestrators: &[OrchestratorSpec],
    active_orchestrator: Option<&str>,
    browse_orchestrator: Option<&str>,
    model_opt: Option<&ConfigOption>,
    effort_opt: Option<&ConfigOption>,
    busy: bool,
    config_anim: u64,
    model_search: &Entity<InputState>,
    store: &Entity<Store>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let query = model_search.read(cx).value().trim().to_lowercase();
    let is_active_provider = viewing == thread.provider_id;
    let valid_orchs: Vec<&OrchestratorSpec> =
        orchestrators.iter().filter(|o| o.error.is_none()).collect();
    let preview_orch =
        browse_orchestrator.and_then(|id| valid_orchs.iter().copied().find(|o| o.id == id));
    let orch_rows: Vec<_> = valid_orchs
        .iter()
        .map(|spec| {
            let active = active_orchestrator == Some(spec.id.as_str());
            let browsing = browse_orchestrator == Some(spec.id.as_str());
            let tid = thread.id.clone();
            let oid = spec.id.clone();
            let planner_sum = short_model_label(
                spec.planner
                    .model
                    .as_deref()
                    .or(Some(&spec.planner.provider)),
                spec.planner.effort.as_deref(),
            );
            let roles_sum = if spec.roles.is_empty() {
                String::new()
            } else {
                let joined = spec
                    .roles
                    .iter()
                    .map(|r| {
                        short_model_label(
                            r.model.as_deref().or(Some(&r.provider)),
                            r.effort.as_deref(),
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(" → {joined}")
            };
            let line = format!("{planner_sum}{roles_sum}");
            div()
                .id(SharedString::from(format!("orch-{tid}-{oid}")))
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .py(px(6.))
                .rounded(px(crate::theme::radius::MD))
                .cursor_pointer()
                .bg(rgb(if browsing { theme.raise } else { theme.pane }))
                .hover(|r| r.bg(rgb(theme.hover)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.browse_orchestrator = Some(oid.clone());
                    this.browse_provider = None;
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme.fg))
                                .truncate()
                                .child(spec.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(rgb(theme.mut_))
                                .truncate()
                                .child(line),
                        ),
                )
                .when(active, |r| r.child(icon("check", 12., theme.acc)))
        })
        .collect();
    let provider_rows: Vec<_> = providers
        .iter()
        .filter(|p| p.available)
        .map(|p| {
            let browsing = preview_orch.is_none() && p.id == viewing;
            let active = p.id == thread.provider_id;
            let tid = thread.id.clone();
            let pid = p.id.clone();
            row(
                SharedString::from(format!("prov-{tid}-{pid}")),
                theme,
                browsing,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.browse_orchestrator = None;
                this.browse_provider = Some(pid.clone());
                this.model_search.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.focus(window, cx);
                });
                cx.notify();
            }))
            .child(icon(
                provider_icon_for(p),
                13.,
                if active { theme.acc } else { theme.mut_ },
            ))
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(provider_display(p)),
            )
            .when(active, |r| {
                r.child(div().size(px(5.)).rounded_full().bg(rgb(theme.fg)))
            })
        })
        .collect();

    let total_models = model_opt.map_or(0, |opt| opt.options.len());
    let mut model_rows = Vec::new();
    if let Some(opt) = model_opt {
        for choice in &opt.options {
            if !query.is_empty()
                && !choice.name.to_lowercase().contains(&query)
                && !choice.value.to_lowercase().contains(&query)
            {
                continue;
            }
            let selected = is_active_provider && choice.value == opt.current;
            let tid = thread.id.clone();
            let pid = viewing.to_owned();
            let cid = opt.id.clone();
            let val = choice.value.clone();
            let target = store.clone();
            model_rows.push(
                row(
                    SharedString::from(format!("opt-{tid}-{pid}-{cid}-{val}")),
                    theme,
                    selected,
                )
                .when(!busy || is_active_provider, |r| {
                    r.on_click(cx.listener(move |this, _, _, cx| {
                        this.open_config = None;
                        target.update(cx, |s, cx| {
                            s.clear_orchestrator(&tid);
                            if is_active_provider {
                                s.set_config(&tid, &cid, &val, cx);
                            } else {
                                s.set_provider(&tid, &pid, Some((&cid, &val)), cx);
                            }
                        });
                        cx.notify();
                    }))
                })
                .child(
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(choice.name.clone()),
                )
                .when(selected, |r| r.child(icon("check", 13., theme.acc))),
            );
        }
    }

    let effort_section = {
        let content = match effort_opt {
            Some(opt) => {
                let chips: Vec<_> = opt
                    .options
                    .iter()
                    .map(|choice| {
                        let selected = is_active_provider && choice.value == opt.current;
                        let tid = thread.id.clone();
                        let pid = viewing.to_owned();
                        let cid = opt.id.clone();
                        let val = choice.value.clone();
                        let target = store.clone();
                        div()
                            .id(SharedString::from(format!("eff-{tid}-{pid}-{cid}-{val}")))
                            .flex_none()
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(crate::theme::radius::MD))
                            .text_size(px(11.5))
                            .cursor_pointer()
                            .when(selected, |b| {
                                b.bg(rgb(theme.raise)).text_color(rgb(theme.fg))
                            })
                            .when(!selected, |b| {
                                b.text_color(rgb(theme.mut_))
                                    .hover(|b| b.bg(rgb(theme.hover)).text_color(rgb(theme.fg)))
                            })
                            .when(!busy || is_active_provider, |b| {
                                b.on_click(cx.listener(move |_, _, _, cx| {
                                    if is_active_provider {
                                        target
                                            .update(cx, |s, cx| s.set_config(&tid, &cid, &val, cx));
                                    } else {
                                        target.update(cx, |s, cx| {
                                            s.set_provider(&tid, &pid, Some((&cid, &val)), cx)
                                        });
                                    }
                                    cx.notify();
                                }))
                            })
                            .child(choice.name.clone())
                    })
                    .collect();
                div().flex().flex_wrap().gap(px(4.)).children(chips)
            }
            None => div()
                .px_1()
                .text_size(px(11.5))
                .text_color(rgb(theme.mut_))
                .child(tr!("Padrão do modelo", "Model default")),
        };

        div()
            .flex()
            .flex_col()
            .flex_none()
            .h(px(66.))
            .gap_1()
            .pt_2()
            .mt_1()
            .border_t_1()
            .border_color(rgb(theme.line))
            .child(
                div()
                    .px_1()
                    .text_size(px(11.))
                    .text_color(rgb(theme.mut_))
                    .child("Effort"),
            )
            .child(content)
    };

    // Só o "effort" veio: a consulta terminou e não há conta ligada.
    let unconnected = viewing == "flux" && model_opt.is_none() && effort_opt.is_some();
    let empty_msg = if unconnected {
        Some(tr!(
            "Conecte o Flux experimental em Configurações",
            "Connect Flux experimental in Settings"
        ))
    } else if total_models == 0 {
        Some(tr!("Carregando modelos…", "Loading models…"))
    } else if model_rows.is_empty() {
        Some(tr!("Nenhum modelo encontrado", "No models found"))
    } else {
        None
    };
    let anim_id = SharedString::from(format!("anim-pop-{}-{config_anim}", thread.id));

    let source = (viewing == "flux")
        .then(|| {
            let accounts = &store.read(cx).flux.connections;
            let names: Vec<_> = accounts.iter().map(|a| flux_account(&a.id)).collect();
            (!names.is_empty())
                .then(|| format!("{} {}", tr!("Conectado:", "Connected:"), names.join(" · ")))
        })
        .flatten();
    let right_col: AnyElement = if let Some(spec) = preview_orch {
        let is_active = active_orchestrator == Some(spec.id.as_str());
        let tid = thread.id.clone();
        let oid = spec.id.clone();
        let target = store.clone();
        let action_el: AnyElement = if is_active {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(8.))
                .py(px(3.))
                .rounded_full()
                .bg(rgba((theme.ok << 8) | 0x22))
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.ok))
                .child(tr!("✓ Ativo", "✓ Active"))
                .into_any_element()
        } else {
            div()
                .id(SharedString::from(format!("orch-activate-{tid}-{oid}")))
                .flex_none()
                .px(px(10.))
                .py(px(4.))
                .rounded(px(crate::theme::radius::MD))
                .bg(rgb(theme.fg))
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.pane))
                .cursor_pointer()
                .when(!busy, |b| {
                    b.hover(|b| b.opacity(0.9))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_config = None;
                            target.update(cx, |s, cx| s.select_orchestrator(&tid, &oid, cx));
                            cx.notify();
                        }))
                })
                .when(busy, |b| b.opacity(0.5))
                .child(tr!("Ativar", "Activate"))
                .into_any_element()
        };

        let planner_model = spec
            .planner
            .model
            .clone()
            .unwrap_or_else(|| spec.planner.provider.clone());
        let planner_card = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(crate::theme::radius::MD))
            .bg(rgb(theme.hover))
            .border_1()
            .border_color(rgb(theme.line))
            .child(icon(provider_icon(&spec.planner.provider), 14., theme.acc))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme.fg))
                    .child(tr!("Orquestrador", "Orchestrator")),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.mut_))
                    .truncate()
                    .child(planner_model),
            )
            .children(spec.planner.effort.as_ref().map(|eff| {
                div()
                    .flex_none()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(crate::theme::radius::SM))
                    .bg(rgb(theme.raise))
                    .text_size(px(10.5))
                    .text_color(rgb(theme.mut_))
                    .child(eff.clone())
            }));

        let role_cards: Vec<_> = spec
            .roles
            .iter()
            .map(|role| {
                let role_model = role.model.clone().unwrap_or_else(|| role.provider.clone());
                let is_wt = role.isolation == "worktree";
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(crate::theme::radius::MD))
                    .bg(rgb(theme.hover))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .min_w_0()
                            .child(icon(provider_icon(&role.provider), 13., theme.mut_))
                            .child(
                                div()
                                    .flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme.fg))
                                            .child(role.name.clone()),
                                    )
                                    .when(is_wt, |d| {
                                        d.child(
                                            div()
                                                .flex_none()
                                                .px(px(5.))
                                                .py(px(1.))
                                                .rounded(px(crate::theme::radius::SM))
                                                .bg(rgba((theme.warn << 8) | 0x22))
                                                .text_size(px(10.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(rgb(theme.warn))
                                                .child("worktree"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .max_w(px(125.))
                                    .truncate()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme.mut_))
                                    .child(role_model),
                            )
                            .children(role.effort.as_ref().map(|eff| {
                                div()
                                    .flex_none()
                                    .px(px(5.))
                                    .py(px(1.))
                                    .rounded(px(crate::theme::radius::SM))
                                    .bg(rgb(theme.raise))
                                    .text_size(px(10.))
                                    .text_color(rgb(theme.mut_))
                                    .child(eff.clone())
                            })),
                    )
                    .when(!role.when.trim().is_empty(), |card| {
                        card.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(theme.mut_))
                                .child(role.when.clone()),
                        )
                    })
            })
            .collect();

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .p(px(10.))
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme.fg))
                                    .child(spec.name.clone()),
                            )
                            .child(action_el),
                    )
                    .when(!spec.description.trim().is_empty(), |hdr| {
                        hdr.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(theme.mut_))
                                .child(spec.description.clone()),
                        )
                    }),
            )
            .child(
                div()
                    .id(SharedString::from(format!(
                        "orch-preview-scroll-{}",
                        thread.id
                    )))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .gap(px(10.))
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme.mut_))
                                    .child(tr!("PLANEJADOR", "PLANNER")),
                            )
                            .child(planner_card),
                    )
                    .when(!spec.roles.is_empty(), |body| {
                        body.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(5.))
                                .child(
                                    div()
                                        .text_size(px(10.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(theme.mut_))
                                        .child(tr!("PAPÉIS DELEGADOS", "DELEGATED ROLES")),
                                )
                                .child(div().flex().flex_col().gap(px(6.)).children(role_cards)),
                        )
                    }),
            )
            .into_any_element()
    } else {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .p(px(8.))
            .gap(px(4.))
            .child(
                div()
                    .flex_none()
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(crate::theme::radius::MD))
                    .bg(rgb(theme.raise))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .child(Input::new(model_search).appearance(false)),
            )
            .children(source.map(|text| {
                div()
                    .flex_none()
                    .px(px(6.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(11.))
                    .text_color(rgb(theme.mut_))
                    .child(text)
            }))
            .child(
                div()
                    .id(SharedString::from(format!("models-scroll-{}", thread.id)))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .gap(px(2.))
                    .overflow_y_scroll()
                    .children(model_rows)
                    .children(empty_msg.map(|msg| {
                        div()
                            .px_2()
                            .py_2()
                            .text_size(px(12.))
                            .text_color(rgb(theme.mut_))
                            .child(msg)
                    })),
            )
            .child(effort_section)
            .into_any_element()
    };

    div()
        .id(SharedString::from(format!("cfg-pop-model-{}", thread.id)))
        .occlude()
        .absolute()
        .left(px(10.))
        .bottom(px(80.))
        .w(px(500.))
        .h(px(336.))
        .rounded(px(crate::theme::radius::XL))
        .bg(rgb(theme.pane))
        .border_1()
        .border_color(rgb(theme.line))
        .shadow_lg()
        .overflow_hidden()
        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
            this.open_config = None;
            this.config_closed_at = Some(Instant::now());
            cx.notify();
        }))
        .child(
            div()
                .flex()
                .size_full()
                .child(
                    // Coluna 1 fixa: Provedores / CLIs
                    div()
                        .flex()
                        .flex_col()
                        .flex_none()
                        .w(px(158.))
                        .h_full()
                        .p(px(8.))
                        .gap(px(2.))
                        .border_r_1()
                        .border_color(rgb(theme.line))
                        .when(!valid_orchs.is_empty(), |col| {
                            col.child(
                                div()
                                    .px_2()
                                    .pb_1()
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme.mut_))
                                    .child("FLUX ORCHESTRATION"),
                            )
                            .children(orch_rows)
                            .child(div().h(px(1.)).my_1().bg(rgb(theme.line)))
                        })
                        .child(
                            div()
                                .px_2()
                                .pb_1()
                                .text_size(px(10.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme.mut_))
                                .child(tr!("PROVEDORES", "PROVIDERS")),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("prov-scroll-{}", thread.id)))
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_h_0()
                                .gap(px(2.))
                                .overflow_y_scroll()
                                .children(provider_rows),
                        ),
                )
                .child(right_col),
        )
        .with_animation(anim_id, motion::anim(motion::POPOVER_MS), |el, delta| {
            el.opacity(delta).bottom(px(72. + 8. * delta))
        })
        .into_any_element()
}

/// Seletor animado de permissões (escudo), no mesmo estilo do seletor de modelos.
fn mode_popover(
    thread: &Thread,
    config_anim: u64,
    store: &Entity<Store>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let options = [
        (
            "ask",
            tr!("Perguntar", "Ask"),
            tr!(
                "Pede aprovação para editar e executar",
                "Asks approval to edit and run"
            ),
            theme.mut_,
        ),
        (
            "auto_edit",
            tr!("Auto-editar", "Auto-edit"),
            tr!(
                "Edita arquivos sem perguntar; comandos pedem",
                "Edits files without asking; commands ask"
            ),
            theme.acc,
        ),
        (
            "autonomous",
            tr!("Autônomo", "Autonomous"),
            tr!(
                "Executa tudo sem pedir aprovação",
                "Runs everything without asking approval"
            ),
            theme.warn,
        ),
    ];

    let rows: Vec<_> = options
        .into_iter()
        .map(|(value, title, desc, color)| {
            let selected = thread.mode == value;
            let tid = thread.id.clone();
            let target = store.clone();
            div()
                .id(SharedString::from(format!("mode-opt-{tid}-{value}")))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py(px(7.))
                .rounded(px(crate::theme::radius::MD))
                .cursor_pointer()
                .when(selected, |r| r.bg(rgb(theme.raise)))
                .hover(|r| r.bg(rgb(if selected { theme.raise } else { theme.hover })))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_config = None;
                    target.update(cx, |s, cx| s.set_mode(&tid, value, cx));
                    cx.notify();
                }))
                .child(icon("shield", 14., color))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_size(px(12.5)).child(title))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(theme.mut_))
                                .child(desc),
                        ),
                )
                .when(selected, |r| r.child(icon("check", 13., theme.acc)))
        })
        .collect();

    let anim_id = SharedString::from(format!("anim-mode-{}-{config_anim}", thread.id));
    div()
        .id(SharedString::from(format!("cfg-pop-mode-{}", thread.id)))
        .occlude()
        .absolute()
        .right(px(10.))
        .bottom(px(80.))
        .w(px(286.))
        .p(px(8.))
        .rounded(px(crate::theme::radius::XL))
        .bg(rgb(theme.pane))
        .border_1()
        .border_color(rgb(theme.line))
        .shadow_lg()
        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
            this.open_config = None;
            this.config_closed_at = Some(Instant::now());
            cx.notify();
        }))
        .child(
            div()
                .px_2()
                .pb_1()
                .text_size(px(11.))
                .text_color(rgb(theme.mut_))
                .child(tr!("Permissões", "Permissions")),
        )
        .child(div().flex().flex_col().gap(px(2.)).children(rows))
        .with_animation(anim_id, motion::anim(motion::POPOVER_MS), |el, delta| {
            el.opacity(delta).bottom(px(72. + 8. * delta))
        })
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn turn_row(
    turn: &Turn,
    turn_idx: usize,
    animate_turn: bool,
    thread: &Thread,
    known: &chips::Known,
    store: &Entity<Store>,
    open: bool,
    last: bool,
    busy: bool,
    open_thoughts: &HashSet<String>,
    open_activities: &HashSet<String>,
    subagents: &[SubagentInfo],
    font_family: &str,
    font_size: f32,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Div {
    let waiting = turn.running
        && turn
            .items
            .iter()
            .any(|i| matches!(i, Item::Permission { allowed: None, .. }));
    let writing = turn.running && matches!(turn.items.last(), Some(Item::Text(_)));
    let running_tool = turn.running && matches!(turn.items.last(), Some(Item::Tool { .. }));
    let color = match (waiting, writing, turn.running, open) {
        (true, _, _, _) => theme.warn,
        (_, true, _, _) => theme.acc,
        (_, _, true, _) => theme.warn,
        (_, _, false, true) => theme.acc,
        _ => theme.mut_,
    };
    let key = (thread.id.clone(), turn.number);
    let dot_el = div()
        .size(px(9.))
        .rounded_full()
        .border_1()
        .border_color(rgb(color))
        .when(waiting || open || turn.running, |dot| dot.bg(rgb(color)));
    let node_dot = if turn.running {
        dot_el
            .with_animation(
                SharedString::from(format!("node-pulse-{}-{}", thread.id, turn.number)),
                crate::motion::looping(1100).with_easing(pulsating_between(0.3, 1.0)),
                |el, delta| el.opacity(delta),
            )
            .into_any_element()
    } else {
        dot_el.into_any_element()
    };
    let node = div()
        .id(SharedString::from(format!(
            "node-{}-{}",
            thread.id, turn.number
        )))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(19.))
        .cursor_pointer()
        .child(node_dot)
        .on_click(cx.listener(move |this, _, _, cx| {
            this.open_turn = (this.open_turn.as_ref() != Some(&key)).then(|| key.clone());
            cx.notify();
        }));

    let tool_kind = turn.items.iter().rev().find_map(|item| match item {
        Item::Tool { kind, .. } => Some(kind.as_str()),
        _ => None,
    });
    let tools: Vec<(&str, bool)> = turn
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Tool { title, failed, .. } => Some((title.as_str(), *failed)),
            _ => None,
        })
        .collect();
    let notes = crate::state::progress_notes(&turn.items);
    let steps: Vec<ActivityStep> = turn
        .items
        .iter()
        .enumerate()
        .filter_map(|(at, item)| match item {
            Item::Tool { title, failed, .. } => Some(ActivityStep::Tool(title, *failed)),
            Item::Text(text) if notes.contains(&at) && text.trim() != "." => {
                Some(ActivityStep::Note(text))
            }
            _ => None,
        })
        .collect();
    // Durante o turno, só o aviso mais recente fica no chat, até chegar outro texto.
    let current_note = notes.last().copied().filter(|&note| {
        turn.running
            && !turn.items[note + 1..]
                .iter()
                .any(|item| matches!(item, Item::Text(_)))
    });
    let show_activity_card = !tools.is_empty() || (turn.running && !writing);
    let activity = show_activity_card.then(|| {
        activity_card(
            turn,
            thread,
            &tools,
            &steps,
            tool_kind.unwrap_or_default(),
            waiting,
            running_tool,
            open_activities,
            &finished_in_turn(turn, subagents),
            theme,
            cx,
        )
    });

    let actions = open.then(|| actions(turn, thread, store, busy, theme, cx));
    let mut visible = crate::state::visible_items(&turn.items);
    visible.retain(|(at, _)| !notes.contains(at) || Some(*at) == current_note);
    let items: Vec<AnyElement> = visible
        .iter()
        .map(|(at, item)| {
            item_view(
                item,
                *at,
                turn,
                thread,
                store,
                open_thoughts,
                font_family,
                font_size,
                theme,
                cx,
            )
        })
        .collect();
    let diff = turn.diff.as_deref().map(|patch| diff_view(patch, theme));
    let has_agent = actions.is_some() || activity.is_some() || !items.is_empty() || diff.is_some();
    let user_time = format_clock(turn.started_at);
    let ai_time = format_clock(turn.finished_at.or(turn.started_at));
    let prompt_copy = flux_protocol::label_project_mentions_with(
        &flux_protocol::label_plugin_mentions(&turn.prompt),
        |pid| known.project_name(pid),
    );
    let user_copy = icon_button(
        SharedString::from(format!("copy-u-{}-{}", thread.id, turn.number)),
        theme,
        "copy",
        tr!("Copiar mensagem", "Copy message"),
    )
    .size(px(22.))
    .on_click(move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(prompt_copy.clone()))
    });

    let user_revert = (!busy).then(|| {
        let id = thread.id.clone();
        let number = turn.number;
        icon_button(
            SharedString::from(format!("undo-u-{}-{}", thread.id, turn.number)),
            theme,
            "undo",
            tr!(
                "Voltar para antes desta mensagem",
                "Go back to before this message"
            ),
        )
        .size(px(22.))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.ask_rewind(id.clone(), number, cx);
        }))
    });

    let ai_text: String = turn
        .items
        .iter()
        .enumerate()
        .filter_map(|(at, i)| match i {
            Item::Text(t) if !notes.contains(&at) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let group = SharedString::from(format!("turn-{}-{}", thread.id, turn.number));
    let ai_footer = (!turn.running && !ai_text.is_empty()).then(|| {
        let copy_btn = icon_button(
            SharedString::from(format!("copy-a-{}-{}", thread.id, turn.number)),
            theme,
            "copy",
            tr!("Copiar resposta", "Copy response"),
        )
        .size(px(22.))
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(ai_text.clone()))
        });
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .pt(px(2.))
            .text_size(px(11.))
            .text_color(rgb(theme.mut_))
            .invisible()
            .group_hover(group.clone(), |b| b.visible())
            .children(ai_time)
            .child(copy_btn)
    });

    div()
        .flex()
        .flex_col()
        .w_full()
        .gap_2()
        .group(group.clone())
        .when(!last, |turn| turn.pb_4())
        .when(last, |turn| turn.pb_4())
        // Mensagem do usuário à direita, em bolha tonal neutra + horário/copiar/retornar.
        .child({
            let bubble = div()
                .flex()
                .flex_col()
                .items_end()
                .w_full()
                .gap(px(3.))
                .child(
                    div()
                        .max_w(px(520.))
                        .px(px(14.))
                        .py(px(9.))
                        .rounded(px(crate::theme::radius::XL))
                        .bg(rgb(theme.raise))
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .children(attachments::attachment_strip(
                            &turn.attachments,
                            &thread.id,
                            false,
                            theme,
                            cx,
                        ))
                        .when(!turn.prompt.trim().is_empty(), |el| {
                            let scope = format!("{}-t{}", thread.id, turn.number);
                            el.child(chips::prompt_view(
                                &scope,
                                &turn.prompt,
                                known,
                                &turn.attachments,
                                theme,
                                cx,
                            ))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .pr(px(4.))
                        .text_size(px(11.))
                        .text_color(rgb(theme.mut_))
                        .invisible()
                        .group_hover(group.clone(), |b| b.visible())
                        .children(user_time)
                        .child(user_copy)
                        .children(user_revert),
                );
            if animate_turn {
                bubble
                    .with_animation(
                        SharedString::from(format!("user-msg-{}-{}", thread.id, turn_idx)),
                        motion::anim(motion::STAGE_MS),
                        |el, delta| el.mt(px(18.0 * (1.0 - delta))).opacity(delta),
                    )
                    .into_any_element()
            } else {
                bubble.into_any_element()
            }
        })
        // Resposta do agente à esquerda (sem bolinha externa duplicada quando há card de atividade).
        .when(has_agent || turn.running, |turn_box| {
            let show_outer_node = activity.is_none();
            // O marcador do turno fica na margem, fora da coluna de texto.
            let marker = div()
                .absolute()
                .left(px(-19.))
                .top(px(1.))
                .when(!open && !turn.running, |m| {
                    m.invisible().group_hover(group.clone(), |b| b.visible())
                })
                .child(node);
            let agent_block = div()
                .relative()
                .flex()
                .items_start()
                .when(show_outer_node, |r| r.child(marker))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .children(actions)
                        .children(items)
                        .children(activity)
                        .children(diff)
                        .children(ai_footer),
                );
            if animate_turn {
                turn_box.child(agent_block.with_animation(
                    SharedString::from(format!("agent-msg-{}-{}", thread.id, turn_idx)),
                    motion::anim(motion::OVERLAY_MS),
                    |el, delta| el.mt(px(10.0 * (1.0 - delta))).opacity(delta),
                ))
            } else {
                turn_box.child(agent_block)
            }
        })
}

/// Garante título de ação em linha única (sem `\n`) para nunca quebrar nem descentralizar o card.
fn single_line_title(title: &str) -> String {
    let first = title
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    first.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Formata duração curta (`12s`, `4m 12s`).
fn format_duration(started: Option<i64>, finished: Option<i64>, running: bool) -> Option<String> {
    let start = started?;
    let end = if running {
        crate::clock::now()
    } else {
        finished?
    };
    let secs = (end - start).max(0);
    if secs < 60 {
        Some(format!("{secs}s"))
    } else {
        Some(format!("{}m {}s", secs / 60, secs % 60))
    }
}

/// Bloco quadrado que segura o ícone de uma ação.
fn icon_tile(theme: Theme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(26.))
        .rounded(px(crate::theme::radius::MD))
        .bg(rgb(theme.raise))
        .border_1()
        .border_color(rgb(theme.line))
}

/// Abre com folga e fecha mais depressa, como os demais painéis.
fn activity_motion(closing: bool) -> Animation {
    motion::anim(if closing {
        motion::CLOSE_MS
    } else {
        motion::REVEAL_MS
    })
}

/// Falha que ficou de pé: nenhuma ação do mesmo tipo deu certo depois dela.
fn unresolved_failure(items: &[Item]) -> bool {
    let mut succeeded = HashSet::new();
    items.iter().rev().any(|item| match item {
        Item::Tool { kind, failed, .. } if *failed => !succeeded.contains(kind.as_str()),
        Item::Tool { kind, .. } => {
            succeeded.insert(kind.as_str());
            false
        }
        _ => false,
    })
}

/// Frase curta do que o agente faz agora, pelo tipo da ação.
fn activity_phrase(kind: &str) -> &'static str {
    match kind {
        "read" => tr!("Lendo arquivos", "Reading files"),
        "edit" => tr!("Editando arquivos", "Editing files"),
        "delete" => tr!("Apagando arquivos", "Deleting files"),
        "move" => tr!("Movendo arquivos", "Moving files"),
        "search" => tr!("Pesquisando no projeto", "Searching the project"),
        "execute" => tr!("Executando comando", "Running a command"),
        "fetch" => tr!("Consultando a web", "Fetching from the web"),
        _ => tr!("Trabalhando", "Working"),
    }
}

/// Atividade do agente em uma pílula, abaixo do texto: frase, contagem e duração.
/// O clique mostra a lista de ações.
#[allow(clippy::too_many_arguments)]
/// Um passo do cartão de atividade.
enum ActivityStep<'a> {
    Tool(&'a str, bool),
    Note(&'a str),
}

#[allow(clippy::too_many_arguments)]
fn activity_card(
    turn: &Turn,
    thread: &Thread,
    tools: &[(&str, bool)],
    steps: &[ActivityStep],
    kind: &str,
    waiting: bool,
    running_tool: bool,
    open_activities: &HashSet<String>,
    finished: &[&SubagentInfo],
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Div {
    let card_key = format!("{}-{}", thread.id, turn.number);
    let expanded = open_activities.contains(&card_key);
    // Enquanto fecha, a lista continua montada para a animação de saída.
    let closing_key = format!("{card_key}:closing");
    let closing = open_activities.contains(&closing_key);
    let any_failed = unresolved_failure(&turn.items);

    let title = if turn.running {
        if waiting {
            tr!("Aguardando aprovação", "Waiting for approval")
        } else if running_tool {
            activity_phrase(kind)
        } else {
            tr!("Pensando", "Thinking")
        }
    } else if any_failed {
        tr!("Concluído com avisos", "Completed with warnings")
    } else {
        tr!("Concluído", "Completed")
    };

    let count_label = match tools.len() {
        0 => None,
        1 => Some(tr!("1 ação", "1 action").to_owned()),
        n => Some(trf!("{} ações", "{} actions", n)),
    };
    let meta = [
        count_label,
        format_duration(turn.started_at, turn.finished_at, turn.running),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");

    let mark: AnyElement = if turn.running && !waiting {
        spinner(
            SharedString::from(format!("act-ring-{card_key}")),
            13.,
            theme.info,
        )
    } else if waiting {
        icon("shield", 13., theme.warn).into_any_element()
    } else if any_failed {
        icon("x", 13., theme.bad).into_any_element()
    } else {
        icon("check", 13., theme.ok).into_any_element()
    };

    let toggle_key = card_key.clone();
    let pill = div()
        .id(SharedString::from(format!("act-head-{card_key}")))
        .debug_selector(|| "activity-pill".into())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .h(px(28.))
        .px(px(12.))
        .rounded_full()
        .border_1()
        .border_color(rgb(theme.line))
        .text_size(px(12.5))
        .when(!tools.is_empty(), |pill| {
            pill.cursor_pointer()
                .hover(|b| b.bg(rgb(theme.hover)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_activity(&toggle_key, cx);
                }))
        })
        .child(mark)
        .child(div().text_color(rgb(theme.fg)).child(title))
        .child(div().text_color(rgb(theme.mut_)).child(meta))
        .when(!tools.is_empty(), |pill| {
            let chevron = icon("chevron-right", 11., theme.mut_);
            if !expanded {
                return pill.child(chevron);
            }
            pill.child(chevron.with_animation(
                SharedString::from(format!("act-chevron-{card_key}-{closing}")),
                activity_motion(closing),
                move |svg, delta| {
                    let open = if closing { 1. - delta } else { delta };
                    svg.with_transformation(Transformation::rotate(percentage(0.25 * open)))
                },
            ))
        });

    let tool_row = |title: &str, failed: bool, in_progress: bool| -> Div {
        let lower = title.to_ascii_lowercase();
        let glyph = if ["read", "leu", "search"].iter().any(|k| lower.contains(k)) {
            "file"
        } else {
            "term"
        };
        let status_el: AnyElement = if in_progress {
            spinner(
                SharedString::from(format!("act-dot-{}-{}", card_key, tools.len())),
                12.,
                theme.info,
            )
        } else if failed {
            icon("x", 12., theme.bad).into_any_element()
        } else {
            icon("check", 12., theme.ok).into_any_element()
        };
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .w_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .flex_1()
                    .min_w_0()
                    .child(icon_tile(theme).child(icon(glyph, 13., theme.mut_)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(MONO_FONT)
                            .text_size(px(12.))
                            .text_color(rgb(theme.fg))
                            .whitespace_nowrap()
                            .truncate()
                            .child(single_line_title(title)),
                    ),
            )
            .child(status_el)
    };

    let history = (expanded && !tools.is_empty()).then(|| {
        let mut done = 0;
        let mut note_lines = 0;
        let mut rows: Vec<Div> = steps
            .iter()
            .map(|step| match step {
                ActivityStep::Tool(title, failed) => {
                    done += 1;
                    let is_last_running = turn.running && running_tool && done == tools.len();
                    tool_row(title, *failed, is_last_running)
                }
                ActivityStep::Note(text) => {
                    note_lines += 1 + text.chars().count() / 90;
                    div()
                        .w_full()
                        .min_w_0()
                        .py(px(4.))
                        .text_size(px(12.))
                        .text_color(rgb(theme.mut_))
                        .child(text.to_string())
                }
            })
            .collect();
        // Subagentes já encerrados deste turno: o clique abre a conversa de cada um.
        rows.extend(finished.iter().map(|agent| {
            let child = agent.child_thread_id.clone();
            let selector = format!("activity-agent-{}", agent.task_id);
            let failed = agent.status != SubagentStatus::Completed;
            div().child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .w_full()
                    .cursor_pointer()
                    .hover(|row| row.bg(rgb(theme.hover)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_agent_window(&child, window, cx);
                    }))
                    .child(icon_tile(theme).child(icon("agent", 13., theme.mut_)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(agent.title.clone()),
                    )
                    .child(if failed {
                        icon("x", 12., theme.bad)
                    } else {
                        icon("check", 12., theme.ok)
                    }),
            )
        }));
        // Altura final: uma linha de 26px por ação, o espaço entre elas e a margem;
        // cada linha extra de aviso soma 18px.
        let limit = if note_lines > 0 { 320. } else { 190. };
        let height = (rows.len() as f32 * 34. + note_lines as f32 * 18. + 10.).min(limit);
        div()
            .id(SharedString::from(format!("act-hist-{card_key}")))
            .w_full()
            .rounded(px(crate::theme::radius::XL))
            .border_1()
            .border_color(rgb(theme.line))
            .px(px(14.))
            .py(px(8.))
            .max_h(px(limit))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(rows)
            .with_animation(
                SharedString::from(format!("act-reveal-{card_key}-{closing}")),
                activity_motion(closing),
                move |list, delta| {
                    let open = if closing { 1. - delta } else { delta };
                    list.max_h(px(height * open)).opacity(open)
                },
            )
    });

    div()
        .flex()
        .flex_col()
        .items_start()
        .w_full()
        .gap(px(6.))
        .child(pill)
        .children(history)
}

/// Subagentes encerrados que começaram durante este turno.
fn finished_in_turn<'a>(turn: &Turn, subagents: &'a [SubagentInfo]) -> Vec<&'a SubagentInfo> {
    let Some(start) = turn.started_at else {
        return Vec::new();
    };
    subagents
        .iter()
        .filter(|a| a.status != SubagentStatus::Working)
        .filter(|a| a.started_at >= start && turn.finished_at.is_none_or(|end| a.started_at <= end))
        .collect()
}

/// O que dá para fazer com o checkpoint de um turno.
fn actions(
    turn: &Turn,
    thread: &Thread,
    store: &Entity<Store>,
    busy: bool,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Div {
    let row = div().flex().items_center().gap_1();
    let Some((before, after)) = turn.checkpoint else {
        return row
            .text_color(rgb(theme.mut_))
            .child(tr!("Turno sem checkpoint", "Turn without checkpoint"));
    };
    let number = turn.number;
    let (id, diff_store) = (thread.id.clone(), store.clone());
    let diff = icon_button(
        SharedString::from(format!("diff-{}-{number}", thread.id)),
        theme,
        "diff",
        tr!("Ver alterações", "View changes"),
    )
    .on_click(move |_, _, cx| diff_store.update(cx, |s, cx| s.toggle_diff(&id, number, after, cx)));
    let id = thread.id.clone();
    let revert = icon_button(
        SharedString::from(format!("revert-{}-{number}", thread.id)),
        theme,
        "undo",
        tr!("Desfazer os arquivos deste turno", "Undo this turn's files"),
    )
    .on_click(cx.listener(move |this, _, _, cx| {
        this.ask_revert(id.clone(), before, cx);
    }));
    row.child(diff).when(!busy, |row| row.child(revert))
}

fn markdown_text_style(font_size: f32, theme: Theme) -> TextViewStyle {
    TextViewStyle {
        is_dark: theme.dark,
        paragraph_gap: rems(1.1),
        heading_base_font_size: px(font_size),
        heading_font_size: Some(std::sync::Arc::new(|level, base| {
            let scale = match level {
                1 => 1.6,
                2 => 1.4,
                3 => 1.22,
                4 => 1.08,
                _ => 1.0,
            };
            px(f32::from(base) * scale)
        })),
        highlight_theme: if theme.dark {
            HighlightTheme::default_dark()
        } else {
            HighlightTheme::default_light()
        },
        inline_code: HighlightStyle {
            color: Some(rgb(theme.fg).into()),
            background_color: Some(rgb(theme.hover).into()),
            ..Default::default()
        },
        code_block: {
            let mut s = StyleRefinement::default().max_h(px(360.));
            s.overflow.y = Some(Overflow::Scroll);
            s
        },
        ..Default::default()
    }
}

fn markdown_inline_code_style(theme: Theme) -> StyleRefinement {
    StyleRefinement::default()
        .px(px(3.))
        .rounded(px(crate::theme::radius::SM))
        .bg(rgb(theme.hover))
}

const CHAT_IMAGE_NODE: &str = "flux-chat-image";

struct ChatImage {
    path: std::path::PathBuf,
    alt: String,
}

fn parse_chat_image(
    node: &markdown_ast::Node,
    cx: &MarkdownParseContext<'_>,
    base: Option<&std::path::Path>,
) -> Option<MarkdownNode> {
    let markdown_ast::Node::Paragraph(paragraph) = node else {
        return None;
    };
    let [markdown_ast::Node::Image(image)] = paragraph.children.as_slice() else {
        return None;
    };
    let path = chat_image_path(&image.url, base)?;
    Some(
        MarkdownNode::new(
            CHAT_IMAGE_NODE,
            ChatImage {
                path,
                alt: image.alt.clone(),
            },
        )
        .text(image.alt.clone())
        .markdown(cx.node_source(node)?.to_owned()),
    )
}

/// O agente cita o arquivo que gerou pelo nome: o caminho relativo vale na pasta dele.
fn chat_image_path(url: &str, base: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    attachments::local_image_path(url).or_else(|| {
        if url.contains("://") {
            return None;
        }
        let path = base?.join(url);
        attachments::local_image_path(path.to_str()?).filter(|path| path.is_file())
    })
}

pub(crate) fn markdown_text_view(
    key: SharedString,
    text: SharedString,
    running: bool,
    font_size: f32,
    theme: Theme,
    shell: Option<WeakEntity<Shell>>,
) -> AnyElement {
    markdown_text_view_in(None, key, text, running, font_size, theme, shell)
}

/// `markdown_text_view` com a pasta onde as imagens de caminho relativo estão.
fn markdown_text_view_in(
    base: Option<std::path::PathBuf>,
    key: SharedString,
    text: SharedString,
    running: bool,
    font_size: f32,
    theme: Theme,
    shell: Option<WeakEntity<Shell>>,
) -> AnyElement {
    let style = markdown_text_style(font_size, theme);
    let inline_code_style = markdown_inline_code_style(theme);
    let table_style = style.clone();
    let table_inline_code_style = inline_code_style.clone();
    let view_key = key.to_string();
    let image_shell = shell.clone();
    let text: SharedString = attachments::thumbnail_images_cached(&view_key, &text).into();
    let view = TextView::markdown(key, text)
        .style(style)
        .markdown_block_parser(move |node, cx| {
            super::markdown_table::parse_table_block(node, cx)
                .or_else(|| parse_chat_image(node, cx, base.as_deref()))
        })
        .markdown_block_renderer(CHAT_IMAGE_NODE, move |node, _, _| {
            let Some(image) = node.data::<ChatImage>() else {
                return div().child(node.as_text().to_owned()).into_any_element();
            };
            let path = image.path.clone();
            let shell = image_shell.clone();
            div()
                .id(SharedString::from(format!("chat-image-{}", path.display())))
                .w(px(360.))
                .max_w_full()
                .h(px(216.))
                .overflow_hidden()
                .rounded(px(crate::theme::radius::MD))
                .bg(rgb(theme.pane))
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    if let Some(shell) = &shell {
                        let _ = shell.update(cx, |shell, cx| {
                            shell.open_chat_link(&path.to_string_lossy(), window, cx);
                        });
                    }
                })
                .child(
                    img(image.path.clone())
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                )
                .when(!image.alt.is_empty(), |el| {
                    let alt: SharedString = image.alt.clone().into();
                    el.tooltip(move |window, cx| Tooltip::new(alt.clone()).build(window, cx))
                })
                .into_any_element()
        })
        .markdown_block_renderer(
            super::markdown_table::TABLE_NODE,
            move |node, window, cx| {
                super::markdown_table::render_table_block(
                    &view_key,
                    node,
                    table_style.clone(),
                    table_inline_code_style.clone(),
                    font_size,
                    theme,
                    window,
                    cx,
                )
            },
        )
        .inline_code_style(inline_code_style)
        // No canto do bloco, copiar no lugar do nome da linguagem.
        .code_block_actions(move |block, _, _| {
            div()
                .rounded(px(crate::theme::radius::MD))
                .bg(rgb(theme.raise))
                .child(Clipboard::new("copy-code").value(block.code()))
        })
        .selectable(true);
    let view = if let Some(shell) = shell {
        view.on_link_click(move |url, event, window, cx| {
            if match event {
                ClickEvent::Mouse(click) => {
                    matches!(click.up.button, MouseButton::Left | MouseButton::Middle)
                }
                ClickEvent::Keyboard(_) => true,
                ClickEvent::Touch(click) => !click.long_press,
            } {
                let _ = shell.update(cx, |shell, cx| shell.open_chat_link(url, window, cx));
            }
        })
    } else {
        view
    };
    let view = if running {
        view.motion(
            TextViewMotion::default()
                .with_stream_fade(Duration::from_millis(motion::STREAM_FADE_MS)),
        )
    } else {
        view
    };
    view.into_any_element()
}

/// O texto entregue ao componente, que só esmaece o que *estende* o anterior. Por isso a linha
/// em branco na frente (o primeiro trecho não substitui um texto vazio) e, enquanto escreve, o
/// link pela metade fica de fora: completado, reescreveria o que já está na tela.
fn stream_source(shown: &str, writing: bool) -> String {
    let shown = if writing {
        without_open_link(shown)
    } else {
        shown
    };
    format!("\n{}", crate::chat_links::linkify(shown))
}

/// Corta do fim um `` `trecho `` ainda aberto ou um `#123` que pode ganhar mais dígitos.
fn without_open_link(text: &str) -> &str {
    let line_start = text.rfind('\n').map_or(0, |at| at + 1);
    let line = &text[line_start..];
    if let Some(at) = line.rfind('`')
        && line.matches('`').count() % 2 == 1
        && !line[..at].ends_with('`')
        && !line[at..].contains(char::is_whitespace)
    {
        return &text[..line_start + at];
    }
    if let Some(at) = line.rfind('#')
        && line[at + 1..].bytes().all(|b| b.is_ascii_digit())
        && line[..at].ends_with([' ', '('])
    {
        return &text[..line_start + at];
    }
    text
}

#[allow(clippy::too_many_arguments)]
fn item_view(
    item: &Item,
    at: usize,
    turn: &Turn,
    thread: &Thread,
    store: &Entity<Store>,
    open_thoughts: &HashSet<String>,
    font_family: &str,
    font_size: f32,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let key = format!("{}-{}-{at}", thread.id, turn.number);
    match item {
        Item::Text(text) => {
            let shown = turn.shown(at, text);
            // Ainda escrevendo: o texto novo segue surgindo esmaecido.
            let writing = turn.running || shown.len() < text.len();
            let base = {
                let store = store.read(cx);
                store
                    .agent_places
                    .get(&thread.id)
                    .map(|place| place.path.as_str())
                    .or_else(|| {
                        let mut all = store.workspaces.iter();
                        all.find(|w| w.id == thread.workspace_id)
                            .map(|w| w.path.as_str())
                    })
                    .map(std::path::PathBuf::from)
            };
            let view = markdown_text_view_in(
                base,
                SharedString::from(key),
                stream_source(shown, writing).into(),
                writing,
                font_size,
                theme,
                Some(cx.entity().downgrade()),
            );
            div()
                .w_full()
                .min_w_0()
                .text_size(px(font_size))
                .line_height(relative(1.6))
                .when_some(resolved_font_family(font_family), |el, f| {
                    el.font_family(f.to_owned())
                })
                .child(view)
                .into_any_element()
        }
        Item::Thought(text) => {
            let shown = open_thoughts.contains(&key);
            // Saindo, a seta já aponta fechado e o texto ainda esmaece.
            let closing = open_thoughts.contains(&format!("{key}:closing"));
            let expanded = shown && !closing;
            let toggle_key = key.clone();
            let preview = text.lines().next().unwrap_or_default().trim().to_owned();
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .id(SharedString::from(format!("thought-{key}")))
                        .flex()
                        .items_center()
                        .gap_2()
                        .max_w_full()
                        .py(px(2.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(rgb(theme.mut_))
                        .hover(|el| el.text_color(rgb(theme.fg)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_thought(&toggle_key, cx);
                        }))
                        .child(if expanded {
                            tr!("▾ Raciocínio", "▾ Reasoning")
                        } else {
                            tr!("▸ Raciocínio", "▸ Reasoning")
                        })
                        .when(!expanded && !preview.is_empty(), |row| {
                            row.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .opacity(0.65)
                                    .child(preview),
                            )
                        }),
                )
                .when(shown, |box_| {
                    box_.child(
                        div()
                            .pl_3()
                            .border_l_2()
                            .border_color(rgb(theme.line))
                            .text_size(px(12.))
                            .text_color(rgb(theme.mut_))
                            .child(text.clone())
                            .with_animation(
                                SharedString::from(format!("thought-{key}-{closing}")),
                                activity_motion(closing),
                                move |el, delta| {
                                    let k = if closing { 1. - delta } else { delta };
                                    el.opacity(k).mt(px(4. * (1. - k)))
                                },
                            ),
                    )
                })
                .into_any_element()
        }
        Item::Tool { title, failed, .. } => div()
            .font_family(MONO_FONT)
            .text_size(px(MONO_SIZE))
            .text_color(rgb(if *failed { theme.bad } else { theme.mut_ }))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(title.clone())
            .into_any_element(),
        Item::Permission {
            request_id,
            title,
            allowed,
        } => {
            let command = div()
                .flex_1()
                .min_w_0()
                .font_family(MONO_FONT)
                .text_size(px(MONO_SIZE))
                .child(title.clone());
            let card = div().flex().items_center().gap_1();
            // Sem resposta num turno encerrado: o pedido caducou.
            if allowed.is_some() || !turn.running {
                let allowed = allowed.unwrap_or(false);
                let name = if allowed { "check" } else { "x" };
                return card
                    .text_color(rgb(theme.mut_))
                    .child(icon(name, 13., if allowed { theme.ok } else { theme.bad }))
                    .child(command)
                    .into_any_element();
            }
            let request = *request_id;
            let choice = |label: &'static str, kind: ButtonKind, decision: &'static str| {
                let (id, store) = (thread.id.clone(), store.clone());
                button(
                    SharedString::from(format!("{decision}-{key}")),
                    theme,
                    kind,
                    label,
                )
                .on_click(move |_, _, cx| {
                    store.update(cx, |s, _| s.resolve(&id, request, decision))
                })
            };
            let head = div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme.warn))
                .child(icon("shield", 14., theme.warn))
                .child(tr!("Permitir este comando?", "Allow this command?"));
            let body = div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .p(px(12.))
                .child(command)
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_end()
                        .gap(px(6.))
                        .child(choice(
                            tr!("Recusar", "Decline"),
                            ButtonKind::Secondary,
                            "deny",
                        ))
                        .child(choice(
                            tr!("Aprovar na sessão", "Allow for session"),
                            ButtonKind::Secondary,
                            "approve_session",
                        ))
                        .child(choice(
                            tr!("Aprovar uma vez", "Allow once"),
                            ButtonKind::Primary,
                            "approve_once",
                        )),
                );
            tray(theme, head, body).into_any_element()
        }
        // Mensagem enviada com o turno em andamento: mesma bolha da mensagem que o abriu.
        Item::User {
            text,
            attachments: files,
        } => div()
            .flex()
            .justify_end()
            .w_full()
            .child(
                div()
                    .max_w(px(520.))
                    .px(px(14.))
                    .py(px(9.))
                    .rounded(px(crate::theme::radius::XL))
                    .bg(rgb(theme.raise))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(attachments::attachment_strip(
                        files, &thread.id, false, theme, cx,
                    ))
                    .child(text.clone()),
            )
            .into_any_element(),
        Item::Visual(drawing) => drawing_view(drawing, theme, cx),
        Item::Notice(message) => div()
            .text_size(px(12.))
            .text_color(rgb(theme.mut_))
            .child(message.clone())
            .into_any_element(),
        Item::Error(message) => div()
            .px_3()
            .py_2()
            .rounded(px(crate::theme::radius::LG))
            .bg(rgba(theme.tint(theme.bad)))
            .text_size(px(12.))
            .text_color(rgb(theme.bad))
            .child(message.clone())
            .into_any_element(),
    }
}

/// Largura máxima do desenho na conversa.
const VISUAL_WIDTH: f32 = 680.;

/// Desenha fora da thread da interface; enquanto isso, um espaço reservado.
fn drawing_view(
    drawing: &std::sync::Arc<crate::visual::Drawing>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    use crate::visual::Lookup;
    let state = crate::visual::lookup(drawing);
    if matches!(state, Lookup::Missing) {
        let drawing = drawing.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .spawn(async move {
                    let visual = crate::visual::render(&drawing.title, &drawing.svg);
                    crate::visual::store(drawing.svg.clone(), visual);
                })
                .await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }
    let note = |text: String| {
        div()
            .text_size(px(12.))
            .text_color(rgb(theme.mut_))
            .child(text)
    };
    match state {
        Lookup::Ready(Some(visual)) => visual_view(&visual, theme, cx),
        Lookup::Ready(None) => {
            let title = &drawing.title;
            note(trf!(
                "Não foi possível desenhar “{title}”.",
                "Could not draw “{title}”."
            ))
            .into_any_element()
        }
        Lookup::Missing | Lookup::Pending => div()
            .h(px(120.))
            .max_w(px(VISUAL_WIDTH))
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(crate::theme::radius::XL))
            .bg(rgb(theme.raise))
            .child(note(tr!("Desenhando…", "Drawing…").into()))
            .into_any_element(),
    }
}

/// O desenho entra direto na resposta, sem moldura; as ações aparecem com o mouse em cima.
fn visual_view(
    visual: &std::sync::Arc<crate::visual::Visual>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let scale = (VISUAL_WIDTH / visual.width).min(1.);
    let key = visual.png.id();
    let group = SharedString::from(format!("visual-{key}"));
    let action = |id: &'static str, label: &'static str| {
        div()
            .id(SharedString::from(format!("visual-{id}-{key}")))
            .debug_selector(move || format!("visual-{id}"))
            .px_2()
            .py_1()
            .rounded(px(crate::theme::radius::MD))
            .cursor_pointer()
            .hover(|b| b.bg(rgb(theme.hover)).text_color(rgb(theme.fg)))
            .child(label)
    };
    let (copied, saved, expanded) = (visual.clone(), visual.clone(), visual.clone());
    let actions = div()
        .absolute()
        .top(px(4.))
        .right(px(4.))
        .flex()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(crate::theme::radius::LG))
        .border_1()
        .border_color(rgb(theme.line))
        .bg(rgb(theme.pane))
        .text_size(px(11.5))
        .text_color(rgb(theme.mut_))
        .invisible()
        .group_hover(group.clone(), |b| b.visible())
        .child(
            action("copy", tr!("Copiar imagem", "Copy image"))
                .on_click(cx.listener(move |this, _, _, cx| this.copy_visual(&copied, cx))),
        )
        .child(
            action("save", tr!("Baixar", "Download"))
                .on_click(cx.listener(move |this, _, _, cx| this.save_visual(&saved, cx))),
        )
        .child(
            action("expand", tr!("Expandir", "Expand"))
                .on_click(cx.listener(move |this, _, _, cx| this.expand_visual(&expanded, cx))),
        );
    let drawing = div()
        .relative()
        .group(group)
        .w(px(visual.width * scale))
        .max_w_full()
        .child(
            gpui_kit::img(visual.png.clone())
                .w(px(visual.width * scale))
                .h(px(visual.height * scale))
                .max_w_full()
                .object_fit(gpui_kit::ObjectFit::Contain),
        )
        .child(actions);
    if cx.reduce_motion() {
        return drawing.into_any_element();
    }
    drawing
        .with_animation(
            SharedString::from(format!("visual-in-{key}")),
            motion::anim(motion::REVEAL_MS),
            |drawing, delta| drawing.opacity(delta),
        )
        .into_any_element()
}

fn diff_view(patch: &str, theme: Theme) -> Div {
    let (add, del) = if theme.dark {
        (0x0c2416, 0x2b1014)
    } else {
        (0xdcf1e4, 0xfae0e2)
    };
    let lines = patch.lines().take(MAX_DIFF_LINES).map(|line| {
        let row = div().px_2().child(if line.is_empty() {
            " ".to_owned()
        } else {
            line.to_owned()
        });
        match line.as_bytes().first() {
            Some(b'+') => row.bg(rgb(add)),
            Some(b'-') => row.bg(rgb(del)),
            _ => row.text_color(rgb(theme.mut_)),
        }
    });
    let hidden = patch.lines().count().saturating_sub(MAX_DIFF_LINES);
    div()
        .flex()
        .flex_col()
        .font_family(MONO_FONT)
        .text_size(px(MONO_SIZE))
        .children(lines)
        .when(patch.is_empty(), |view| {
            view.child(tr!("Nenhum arquivo mudou.", "No files changed."))
        })
        .when(hidden > 0, |view| {
            view.child(trf!("… mais {} linhas", "… {} more lines", hidden))
        })
}

#[cfg(test)]
mod tests {
    #[core::prelude::v1::test]
    fn streamed_text_only_ever_grows_so_the_fade_is_not_cut() {
        let text = "Veja `src/main.rs` e o PR #145.\n\n```rust\nlet a = 1;\n```\nfim `a b` ok";
        let mut previous = super::stream_source("", true);
        assert_eq!(previous, "\n", "o primeiro trecho precisa estender algo");
        for (at, c) in text.char_indices() {
            let next = super::stream_source(&text[..at + c.len_utf8()], true);
            assert!(next.starts_with(&previous), "{previous:?} -> {next:?}");
            previous = next;
        }
        assert!(super::stream_source(text, false).starts_with(&previous));
        assert!(previous.contains("(flux:file/src/main.rs)"));
    }

    use super::*;

    #[core::prelude::v1::test]
    fn plugin_search_filters_disabled_plugins_and_inserts_reference() {
        let plugin: PluginInfo = serde_json::from_value(serde_json::json!({
            "id": "uso-tps", "name": "Uso e TPS", "version": "1.0", "description": "",
            "dir": "/tmp/uso-tps", "state": "disabled", "error": null,
            "commands": [], "blocks": []
        }))
        .unwrap();
        let items = plugin_mention_candidates("TPS", std::slice::from_ref(&plugin), &[]);
        assert_eq!(items.len(), 1);
        assert!(items[0].subtitle.contains("Desativado"));
        let (text, _) = apply_mention("Edite $tps", 6, 10, &items[0].insert);
        let mentions = flux_protocol::plugin_mentions(&text);
        assert_eq!(mentions[0].1.id, "uso-tps");
        assert_eq!(active_mention("Edite $tp", 9), Some((6, "tp")));
        assert_eq!(active_mention("valor$5", 7), Some((5, "5")));
        assert_eq!(active_mention("$Uso e TPS", 10), Some((0, "Uso e TPS")));
        let official = OfficialPlugin {
            id: "uso-tps".into(),
            ..Default::default()
        };
        assert!(plugin_mention_candidates("", &[plugin], &[official]).is_empty());
    }

    #[core::prelude::v1::test]
    fn active_mention_detects_at_token_and_filters_candidates() {
        assert_eq!(active_mention("@", "@".len()), Some((0, "")));
        assert_eq!(active_mention("@pl", "@pl".len()), Some((0, "pl")));
        assert_eq!(active_mention("oi @gr", "oi @gr".len()), Some((3, "gr")));
        assert_eq!(active_mention("@plugin cria", "@plugin cria".len()), None);
        assert_eq!(active_mention("user@domain", "user@domain".len()), None);
        assert_eq!(active_mention("#", "#".len()), Some((0, "")));
        assert_eq!(
            active_mention("ver #lun", "ver #lun".len()),
            Some((4, "lun"))
        );
        assert_eq!(active_mention("foo#bar", "foo#bar".len()), None);

        let projects = vec![
            Project {
                id: "p1".into(),
                name: "Luna ADE".into(),
                root_path: "/tmp/luna".into(),
            },
            Project {
                id: "p2".into(),
                name: "Site".into(),
                root_path: "/tmp/site".into(),
            },
        ];
        let proj_hits = project_mention_candidates("luna", &projects);
        assert_eq!(proj_hits.len(), 1);
        assert_eq!(proj_hits[0].title, "#Luna ADE");
        assert!(proj_hits[0].insert.starts_with("#[flux-project:"));
        assert!(project_mention_candidates("inexistente", &projects).is_empty());

        let spoofed = flux_protocol::encode_project_mention(&flux_protocol::ProjectMention {
            id: "p1".into(),
            name: "NomeForjado".into(),
        });
        assert_eq!(
            format_queued_preview(&format!("Revisar {spoofed}"), &projects),
            "Revisar #Luna ADE"
        );

        let agent = vec![ChatCommand {
            name: "compact".into(),
            description: "Compacta contexto".into(),
            source: "agent".into(),
        }];
        let skills = vec![
            ChatCommand {
                name: "grill-me".into(),
                description: "Entrevista rápida".into(),
                source: "skill".into(),
            },
            ChatCommand {
                name: "compact".into(),
                description: "Duplicado".into(),
                source: "skill".into(),
            },
        ];
        let all = mention_candidates("", &agent, &skills);
        assert_eq!(all.len(), 9);
        assert_eq!(all[3].name, "computer");
        assert_eq!(all[4].name, "reload");
        assert_eq!(all[5].name, "flux-browser chromium");
        assert_eq!(all[6].name, "flux-browser obscura");
        assert_eq!(all[0].name, "plugin-flux");
        assert_eq!(all[1].name, "flux-orchestration");
        assert_eq!(all[2].name, "flux-browser");

        let filtered = mention_candidates("gr", &agent, &skills);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].name, "grill-me");

        assert_eq!(apply_mention("oi @gr", 3, 6, "grill-me").0, "oi @grill-me ");
        assert_eq!(
            apply_mention("@flux", 0, 5, "flux-orchestration").0,
            orchestration_template()
        );
        assert_eq!(
            single_line_title("python3 - <<'EOF'\nimport json\n# 1. Teste"),
            "python3 - <<'EOF'"
        );
        assert_eq!(
            single_line_title("\n   cargo   test   -p flux-app \nlinha 2"),
            "cargo test -p flux-app"
        );
    }

    #[core::prelude::v1::test]
    fn mention_works_in_the_middle_of_the_orchestration_prompt() {
        let text = "- Planejador: @cla\n- Revisor:";
        let cursor = text.find('\n').unwrap();
        assert_eq!(active_mention(text, cursor), Some((14, "cla")));
        let (next, end) = apply_mention(text, 14, cursor, "claude/haiku");
        assert_eq!(next, "- Planejador: @claude/haiku\n- Revisor:");
        assert_eq!(&next[end..], "\n- Revisor:");
    }

    #[core::prelude::v1::test]
    fn unified_mentions_include_and_filter_models() {
        let providers = vec![
            Provider {
                id: "claude".into(),
                command: vec!["claude-agent-acp".into()],
                available: true,
                config_options: vec![
                    ConfigOption {
                        id: "model".into(),
                        name: "Model".into(),
                        category: "model".into(),
                        current: "claude-sonnet-5-6".into(),
                        options: vec![flux_protocol::ConfigChoice {
                            value: "claude-sonnet-5-6".into(),
                            name: "Claude Sonnet 5.6".into(),
                        }],
                    },
                    ConfigOption {
                        id: "effort".into(),
                        name: "Effort".into(),
                        category: "thought_level".into(),
                        current: "medium".into(),
                        options: vec![
                            flux_protocol::ConfigChoice {
                                value: "low".into(),
                                name: "Low".into(),
                            },
                            flux_protocol::ConfigChoice {
                                value: "high".into(),
                                name: "High".into(),
                            },
                        ],
                    },
                ],
                label: Some("Claude Code".into()),
                base: None,
                env: std::collections::BTreeMap::new(),
                custom_account: false,
            },
            Provider {
                id: "codex".into(),
                command: vec!["codex-acp".into()],
                available: false,
                config_options: Vec::new(),
                label: None,
                base: None,
                env: std::collections::BTreeMap::new(),
                custom_account: false,
            },
        ];
        let cache = HashMap::new();
        let all = mention_candidates_unified("", &providers, &cache, &[], &[]);
        let models: Vec<_> = all.iter().filter(|item| item.group == "Modelos").collect();
        assert_eq!(models[0].insert, "claude");
        assert_eq!(models[0].icon, Some("claude"));
        assert_eq!(models[1].insert, "claude/claude-sonnet-5-6");
        assert_eq!(models[1].icon, Some("claude"));
        assert!(models[1].subtitle.contains("low, high"));
        assert!(
            all.iter().any(|i| i.group == "Comandos"
                && i.insert == "plugin-flux"
                && i.icon == Some("cube"))
        );

        let by_model = mention_candidates_unified("sonnet", &providers, &cache, &[], &[]);
        assert_eq!(by_model.len(), 1);
        assert_eq!(by_model[0].title, "@claude/claude-sonnet-5-6");

        let by_prov = mention_candidates_unified("claude", &providers, &cache, &[], &[]);
        assert_eq!(by_prov.len(), 2);
        assert_eq!(by_prov[0].insert, "claude");
        assert_eq!(by_prov[1].insert, "claude/claude-sonnet-5-6");
    }

    #[core::prelude::v1::test]
    fn unified_mentions_include_uncached_cli_and_prioritize_provider_prefix() {
        let providers = vec![
            Provider {
                id: "antigravity".into(),
                command: vec!["agy".into(), "acp".into()],
                available: true,
                config_options: vec![ConfigOption {
                    id: "model".into(),
                    name: "Model".into(),
                    category: "model".into(),
                    current: "claude-sonnet-4".into(),
                    options: vec![flux_protocol::ConfigChoice {
                        value: "claude-sonnet-4".into(),
                        name: "Claude Sonnet 4".into(),
                    }],
                }],
                label: Some("Antigravity".into()),
                base: None,
                env: std::collections::BTreeMap::new(),
                custom_account: false,
            },
            Provider {
                id: "claude".into(),
                command: vec!["claude-agent-acp".into()],
                available: true,
                config_options: Vec::new(),
                label: Some("Claude Code".into()),
                base: None,
                env: std::collections::BTreeMap::new(),
                custom_account: false,
            },
        ];
        let cache = HashMap::new();
        let results = mention_candidates_unified("clau", &providers, &cache, &[], &[]);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].insert, "claude");
        assert!(results[0].subtitle.contains("CLI instalada"));
        assert_eq!(results[1].insert, "antigravity/claude-sonnet-4");
    }

    #[core::prelude::v1::test]
    fn exclamation_calls_models_and_at_calls_the_rest() {
        assert_eq!(active_mention("peça ao !lu", 12), Some((9, "lu")));
        assert_eq!(active_mention("Ótimo!", 7), None);
        let (text, _) = apply_mention("use !lu", 4, 7, "codex/luna");
        assert_eq!(text, "use @codex/luna ");
        let providers = vec![Provider {
            id: "codex".into(),
            command: vec!["codex-acp".into()],
            available: true,
            config_options: Vec::new(),
            label: None,
            base: None,
            env: Default::default(),
            custom_account: false,
        }];
        let kinds = |sigil| {
            mention_items_for(Some(sigil), "", &providers, &HashMap::new(), &[], &[])
                .iter()
                .map(|item| item.badge_kind == "model")
                .collect::<Vec<_>>()
        };
        assert_eq!(kinds(b'!'), [true]);
        assert!(!kinds(b'@').is_empty() && !kinds(b'@').contains(&true));
    }

    #[core::prelude::v1::test]
    fn find_mention_ranges_highlights_models_and_commands() {
        let prompt = "Use @antigravity/gemini-helium e @claude/haiku.\nVeja @codex e @plugin-flux! Email a@b.com ou @ solto.";
        let found: Vec<&str> = find_mention_ranges(prompt)
            .into_iter()
            .map(|r| &prompt[r])
            .collect();
        assert_eq!(
            found,
            vec![
                "@antigravity/gemini-helium",
                "@claude/haiku",
                "@codex",
                "@plugin-flux"
            ]
        );
    }
}

#[cfg(test)]
mod table_tests {
    use super::markdown_text_view;
    use gpui_kit::prelude::*;
    use gpui_kit::{
        Context, IntoElement, Modifiers, MouseButton, Render, ScrollDelta, ScrollEvent,
        ScrollHandle, SharedString, TouchPhase, Window, div, point, px, size,
    };

    struct TableHarness {
        md: SharedString,
        width: f32,
        chat_scroll: ScrollHandle,
        filler_height: f32,
    }

    impl Render for TableHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("chat-scroll-test")
                .w(px(self.width))
                .h(px(220.))
                .overflow_y_scroll()
                .track_scroll(&self.chat_scroll)
                .child(markdown_text_view(
                    "tbl-test".into(),
                    self.md.clone(),
                    false,
                    14.,
                    crate::theme::DARK,
                    None,
                ))
                .when(self.filler_height > 0., |d| {
                    d.child(div().w_full().h(px(self.filler_height)))
                })
        }
    }

    #[core::prelude::v1::test]
    fn relative_chat_image_resolves_inside_the_agent_folder() {
        let dir = std::env::temp_dir().join(format!("flux-img-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("cena.png"), b"x").unwrap();
        let found = super::chat_image_path("cena.png", Some(&dir));
        assert_eq!(found, Some(dir.join("cena.png")));
        assert_eq!(super::chat_image_path("outra.png", Some(&dir)), None);
        assert_eq!(super::chat_image_path("cena.png", None), None);
        assert_eq!(
            super::chat_image_path("https://x.test/cena.png", Some(&dir)),
            None
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn pump(cx: &mut gpui_kit::VisualTestContext) {
        cx.run_until_parked();
    }

    #[gpui::test]
    fn wide_markdown_table_shows_horizontal_scrollbar_when_narrow(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let wide_md = "| Coluna Alpha | Coluna Beta | Coluna Gamma | Coluna Delta | Coluna Epsilon |\n\
                       | --- | --- | --- | --- | --- |\n\
                       | Valor longo um | Valor longo dois | Valor longo três | Valor longo quatro | Valor longo cinco |\n\
                       | Outro dado A | Outro dado B | Outro dado C | Outro dado D | Outro dado E |";
        let chat_scroll = ScrollHandle::new();
        let (view, cx) = cx.add_window_view(|_, _| TableHarness {
            md: wide_md.into(),
            width: 260.,
            chat_scroll: chat_scroll.clone(),
            filler_height: 400.,
        });
        cx.simulate_resize(size(px(300.), px(260.)));
        pump(cx);
        let bar = cx.debug_bounds("md-table-scrollbar");
        eprintln!("chat estreito (260px, browser 75%): md-table-scrollbar={bar:?}");
        assert!(
            bar.is_some(),
            "tabela larga no chat estreito deve exibir barra horizontal sempre visível"
        );

        // Redimensionar para largo: a barra deve sumir quando a tabela cabe.
        view.update(cx, |h, cx| {
            h.width = 1400.;
            cx.notify();
        });
        cx.simulate_resize(size(px(1440.), px(400.)));
        pump(cx);
        let bar_wide = cx.debug_bounds("md-table-scrollbar");
        eprintln!("chat largo (1400px): md-table-scrollbar={bar_wide:?}");
        assert!(
            bar_wide.is_none(),
            "tabela que cabe na largura disponível não deve mostrar barra horizontal"
        );

        // Voltar a estreitar (simulando abrir o painel Navegador 75%): barra reaparece.
        view.update(cx, |h, cx| {
            h.width = 260.;
            cx.notify();
        });
        cx.simulate_resize(size(px(300.), px(260.)));
        pump(cx);
        let bar_narrow_again = cx.debug_bounds("md-table-scrollbar");
        eprintln!("chat estreito novamente (260px): md-table-scrollbar={bar_narrow_again:?}");
        assert!(
            bar_narrow_again.is_some(),
            "barra horizontal deve reaparecer ao estreitar o chat"
        );
    }

    #[gpui::test]
    fn narrow_markdown_table_hides_scrollbar(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let small_md = "| A | B |\n| --- | --- |\n| 1 | 2 |";
        let (_view, cx) = cx.add_window_view(|_, _| TableHarness {
            md: small_md.into(),
            width: 400.,
            chat_scroll: ScrollHandle::new(),
            filler_height: 0.,
        });
        cx.simulate_resize(size(px(440.), px(260.)));
        pump(cx);
        let bar = cx.debug_bounds("md-table-scrollbar");
        eprintln!("tabela pequena (400px): md-table-scrollbar={bar:?}");
        assert!(bar.is_none(), "tabela que cabe não deve exibir barra");
    }

    #[gpui::test]
    fn markdown_table_wheel_routing_and_bar_drag(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let wide_md = "| Coluna Alpha | Coluna Beta | Coluna Gamma | Coluna Delta | Coluna Epsilon |\n\
                       | --- | --- | --- | --- | --- |\n\
                       | Valor longo um | Valor longo dois | Valor longo três | Valor longo quatro | Valor longo cinco |\n\
                       | Outro dado A | Outro dado B | Outro dado C | Outro dado D | Outro dado E |";
        let chat_scroll = ScrollHandle::new();
        let (_view, cx) = cx.add_window_view(|_, _| TableHarness {
            md: wide_md.into(),
            width: 260.,
            chat_scroll: chat_scroll.clone(),
            filler_height: 500.,
        });
        cx.simulate_resize(size(px(300.), px(260.)));
        pump(cx);

        let vp = cx
            .debug_bounds("md-table-viewport")
            .expect("viewport da tabela");
        let bar = cx
            .debug_bounds("md-table-scrollbar")
            .expect("barra horizontal da tabela");
        let table_handle = || {
            super::super::markdown_table::LAST_TABLE_SCROLL
                .with(|slot| slot.borrow().clone())
                .expect("ScrollHandle da tabela")
        };

        // 1) Roda vertical normal: rola o chat e não move a tabela.
        let chat_before = chat_scroll.offset().y;
        let tbl_before = table_handle().offset().x;
        cx.simulate_event(ScrollEvent {
            position: vp.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(-60.))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: Default::default(),
        });
        pump(cx);
        eprintln!(
            "roda normal: chat y {chat_before:?} -> {:?}, table x {tbl_before:?} -> {:?}",
            chat_scroll.offset().y,
            table_handle().offset().x
        );
        assert!(
            chat_scroll.offset().y < chat_before,
            "roda normal deve rolar a conversa"
        );
        assert_eq!(
            table_handle().offset().x,
            tbl_before,
            "roda normal não deve mover a tabela"
        );

        // Reseta o chat para o topo.
        chat_scroll.set_offset(point(px(0.), px(0.)));
        pump(cx);

        // 2) Shift + roda: move a tabela e NÃO rola o chat.
        cx.simulate_event(ScrollEvent {
            position: vp.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(-80.))),
            modifiers: Modifiers {
                shift: true,
                ..Modifiers::default()
            },
            touch_phase: TouchPhase::Moved,
            source: Default::default(),
        });
        pump(cx);
        let after_shift = table_handle().offset().x;
        eprintln!(
            "Shift+roda: chat y={:?}, table x={after_shift:?}",
            chat_scroll.offset().y
        );
        assert_eq!(
            chat_scroll.offset().y,
            px(0.),
            "Shift+roda sobre tabela larga não deve rolar a conversa"
        );
        assert!(
            after_shift < px(0.),
            "Shift+roda deve mover a tabela horizontalmente"
        );

        // 3) Gesto horizontal: move a tabela e NÃO rola o chat.
        cx.simulate_event(ScrollEvent {
            position: vp.center(),
            delta: ScrollDelta::Pixels(point(px(-90.), px(-10.))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: Default::default(),
        });
        pump(cx);
        let after_gesture = table_handle().offset().x;
        eprintln!(
            "gesto lateral: chat y={:?}, table x={after_gesture:?}",
            chat_scroll.offset().y
        );
        assert_eq!(
            chat_scroll.offset().y,
            px(0.),
            "gesto horizontal sobre tabela larga não deve rolar a conversa"
        );
        assert!(
            after_gesture < after_shift,
            "gesto horizontal deve mover a tabela horizontalmente"
        );

        // Reseta a tabela para a esquerda e atualiza o frame antes de arrastar o thumb.
        table_handle().set_offset(point(px(0.), px(0.)));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();

        // 4) Arraste na barra horizontal: move o offset horizontal real da tabela.
        cx.simulate_mouse_down(
            point(bar.origin.x + px(20.), bar.center().y),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.simulate_mouse_move(
            point(bar.origin.x + px(140.), bar.center().y),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.simulate_mouse_up(
            point(bar.origin.x + px(140.), bar.center().y),
            MouseButton::Left,
            Modifiers::default(),
        );
        pump(cx);
        let after_drag = table_handle().offset().x;
        eprintln!(
            "arraste na barra: chat y={:?}, table x={after_drag:?}",
            chat_scroll.offset().y
        );
        assert_eq!(
            chat_scroll.offset().y,
            px(0.),
            "arrastar a barra horizontal não deve rolar a conversa"
        );
        assert!(
            after_drag < px(0.),
            "arrastar md-table-scrollbar deve mover o offset horizontal da tabela (got {after_drag:?})"
        );
    }

    #[gpui::test]
    fn markdown_table_with_inline_formatting_shows_scrollbar_when_narrow(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let rich_md = "| Recurso | Código | Link | Descrição longa |\n\
                       | --- | --- | --- | --- |\n\
                       | **Negrito** | `let x = 1;` | [Docs](https://example.com) | Texto com *itálico* e <code>html</code> |";
        let (_view, cx) = cx.add_window_view(|_, _| TableHarness {
            md: rich_md.into(),
            width: 260.,
            chat_scroll: ScrollHandle::new(),
            filler_height: 0.,
        });
        cx.simulate_resize(size(px(300.), px(260.)));
        pump(cx);
        let bar = cx.debug_bounds("md-table-scrollbar");
        eprintln!("tabela rica (260px): md-table-scrollbar={bar:?}");
        assert!(
            bar.is_some(),
            "tabela com formatação inline deve manter barra horizontal quando estreita"
        );
    }

    #[core::prelude::v1::test]
    fn empty_mention_lists_all_official_flux_commands_first() {
        use super::mention_candidates_unified;
        use flux_protocol::{ChatCommand, ConfigChoice, ConfigOption, Provider};
        use std::collections::HashMap;

        let providers = vec![Provider {
            id: "claude".into(),
            command: vec!["claude-agent-acp".into()],
            available: true,
            config_options: vec![ConfigOption {
                id: "model".into(),
                name: "Model".into(),
                category: "model".into(),
                current: "sonnet".into(),
                options: vec![ConfigChoice {
                    value: "sonnet".into(),
                    name: "Sonnet".into(),
                }],
            }],
            label: None,
            base: None,
            env: Default::default(),
            custom_account: false,
        }];
        let agent_cmds = vec![ChatCommand {
            name: "review".into(),
            description: "Agente".into(),
            source: "agent".into(),
        }];
        let skills = vec![ChatCommand {
            name: "my-skill".into(),
            description: "Skill".into(),
            source: "skill".into(),
        }];

        // Sem texto após `@`: todos os comandos oficiais do Flux vêm primeiro.
        let empty =
            mention_candidates_unified("", &providers, &HashMap::new(), &agent_cmds, &skills);
        let flux_count = empty.iter().take_while(|i| i.badge_kind == "flux").count();
        assert_eq!(
            flux_count, 7,
            "todos os 7 comandos oficiais devem vir no topo"
        );
        assert!(
            empty
                .iter()
                .skip(flux_count)
                .all(|i| i.badge_kind != "flux")
        );
        assert_eq!(empty[flux_count].badge_kind, "model");

        // Com texto após `@`: mantém a busca/ordenação atual (modelos antes de comandos).
        let filtered =
            mention_candidates_unified("f", &providers, &HashMap::new(), &agent_cmds, &skills);
        assert!(filtered.iter().any(|i| i.badge_kind == "flux"));
        let with_model =
            mention_candidates_unified("cl", &providers, &HashMap::new(), &agent_cmds, &skills);
        assert_eq!(with_model[0].badge_kind, "model");
    }
}

#[cfg(test)]
mod finished_tests {
    use super::{SubagentInfo, Turn, finished_in_turn};

    #[test]
    fn only_ended_agents_of_the_turn_are_listed() {
        let agent = |id: &str, started_at: i64, status: &str| -> SubagentInfo {
            serde_json::from_value(serde_json::json!({
                "task_id": id, "parent_thread_id": "t", "child_thread_id": id, "title": id,
                "role": "", "provider": "mock", "isolation": "shared",
                "status": status, "started_at": started_at
            }))
            .unwrap()
        };
        let turn = Turn {
            started_at: Some(10),
            finished_at: Some(20),
            ..Turn::default()
        };
        let all = [
            agent("antes", 5, "completed"),
            agent("feito", 12, "completed"),
            agent("rodando", 13, "working"),
            agent("depois", 30, "failed"),
        ];
        let ids: Vec<_> = finished_in_turn(&turn, &all)
            .iter()
            .map(|a| a.task_id.clone())
            .collect();
        assert_eq!(ids, ["feito"]);
    }
}

#[cfg(test)]
mod retry_tests {
    use super::{Item, unresolved_failure};

    #[core::prelude::v1::test]
    fn a_failure_followed_by_a_successful_retry_is_not_a_warning() {
        let tool = |kind: &str, failed| Item::Tool {
            id: String::new(),
            title: String::new(),
            kind: kind.into(),
            failed,
        };
        let failed = tool("execute", true);
        assert!(unresolved_failure(std::slice::from_ref(&failed)));
        assert!(!unresolved_failure(&[
            failed.clone(),
            tool("execute", false)
        ]));
        // Outra coisa dar certo não conta, nem um acerto anterior à falha.
        assert!(unresolved_failure(&[failed.clone(), tool("read", false)]));
        assert!(unresolved_failure(&[tool("execute", false), failed]));
    }
}
