//! Bots: o cabeçalho e a conversa escolhida.

use super::bots_hub::older_link;
use super::*;
use crate::blocks::panel;
use crate::components::{self, ButtonKind};
use crate::shell::exit;
use flux_protocol::tr;

/// Cor do ponto (nenhum quando ocioso) e descrição do estado de um bot.
pub(super) fn bot_status(
    store: &Store,
    theme: Theme,
    id: Option<&str>,
) -> (Option<u32>, &'static str) {
    let waiting = id.is_some_and(|id| {
        store.attention.iter().any(|item| item.thread_id == id)
            || store.pending_questions.contains_key(id)
    });
    let state = id
        .and_then(|id| {
            store
                .bot_threads
                .iter()
                .chain(store.threads.iter())
                .find(|thread| thread.id == id)
        })
        .map(|thread| thread.state);
    if waiting {
        return (Some(theme.warn), tr!("Aguardando você", "Waiting for you"));
    }
    match state {
        Some(AgentState::Working) => (Some(theme.info), tr!("Trabalhando", "Working")),
        Some(AgentState::WaitingApproval) => {
            (Some(theme.warn), tr!("Aguardando você", "Waiting for you"))
        }
        Some(AgentState::Done) => (Some(theme.ok), tr!("Concluído", "Done")),
        Some(AgentState::Error) => (Some(theme.bad), tr!("Falhou", "Failed")),
        _ => (None, tr!("Disponível", "Available")),
    }
}

impl Shell {
    /// Conversa aberta na central; sem escolha, a do Flux Bot.
    pub(super) fn page_thread(&self, store: &Store) -> Option<String> {
        if !self.bot_chat_open {
            return None;
        }
        self.bot_page
            .clone()
            .filter(|id| store.bot_threads.iter().any(|bot| &bot.id == id))
            .or_else(|| store.assistant_thread_id.clone())
    }

    /// Chat completo de uma conversa fora dos painéis; `None` enquanto ela não carrega.
    pub(super) fn thread_chat(
        &self,
        tid: &str,
        trim: impl FnOnce(&mut crate::state::Chat),
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let theme = self.theme;
        let tid = tid.to_owned();
        let (connected, ui_privileged) = {
            let s = self.store.read(cx);
            (s.connected, s.ui_privileged)
        };
        let store = self.store.read(cx);
        let mut state = store.chats.get(&tid)?.clone();
        let thread = store.thread_of(&tid)?;
        let composer = self.composers.get(&tid)?;
        trim(&mut state);
        let (state, thread, providers, orchestrators, active_orch, model_cache, skills) = (
            state,
            thread,
            store.providers.clone(),
            store.orchestrators.clone(),
            store.thread_orchestrators.get(&tid).cloned(),
            store.model_cache.clone(),
            store.skills.clone(),
        );
        let pending_q_owned = store.pending_questions.get(&tid).cloned();
        let answered_q_owned = store
            .answered_questions
            .get(&tid)
            .cloned()
            .unwrap_or_default();
        let answered_times_owned = store.answered_question_times.clone();
        let pending_cred_owned = store
            .pending_credentials
            .get(&tid)
            .and_then(|list| list.first())
            .cloned();
        let resolved_creds_owned = store
            .resolved_credentials
            .get(&tid)
            .cloned()
            .unwrap_or_default();
        let pending_wt_owned = store
            .pending_worktrees
            .get(&tid)
            .and_then(|list| list.first())
            .cloned();
        let queued_owned = store.queued_prompts.get(&tid).cloned().unwrap_or_default();
        let followups_owned = store.followups.get(&tid).cloned().unwrap_or_default();
        let subagents = store.subagents.get(&tid).cloned().unwrap_or_default();
        let pending_q = pending_q_owned
            .as_ref()
            .and_then(|req| self.question_drafts.get(&tid).map(|d| (req, d)));
        let pending_cred = pending_cred_owned.as_ref().and_then(|req| {
            let ready = store.has_credential_token(&req.request_id);
            self.credential_drafts
                .get(&req.request_id)
                .map(|d| (req, d, ready))
        });
        let pending_vault_owned = store
            .pending_vault_approvals
            .get(&tid)
            .and_then(|list| list.first())
            .cloned();
        let pending_vault = pending_vault_owned
            .as_ref()
            .map(|req| (req, store.has_vault_token(&req.request_id)));
        let animate_last_turn = self
            .last_sent_turn
            .as_ref()
            .filter(|(id, _)| id == &tid)
            .map(|(_, idx)| *idx);
        let draft_atts: Vec<flux_protocol::ChatAttachment> = self
            .draft_attachments
            .get(&tid)
            .cloned()
            .unwrap_or_default();
        Some(
            chat(
                &state,
                &thread,
                &providers,
                &orchestrators,
                active_orch.as_deref(),
                &model_cache,
                &skills,
                composer,
                &self.store,
                self.open_turn.as_ref(),
                self.open_config.as_ref(),
                1.,
                self.browse_provider.as_deref(),
                self.browse_orchestrator.as_deref(),
                self.config_anim,
                &self.model_search,
                &self.open_thoughts,
                &self.open_activities,
                self.drag.is_some(),
                self.mention_idx,
                self.mention_anim,
                &self.mention_scroll,
                self.mention_dismissed.as_deref(),
                animate_last_turn,
                pending_q,
                &answered_q_owned,
                &answered_times_owned,
                pending_cred,
                pending_vault,
                &resolved_creds_owned,
                pending_wt_owned.as_ref(),
                ui_privileged,
                connected,
                &queued_owned,
                &followups_owned,
                &subagents,
                None,
                None,
                &draft_atts,
                &self.font_family,
                self.font_size,
                theme,
                cx,
            )
            .into_any_element(),
        )
    }

    /// Qual navegador o bot usa. Escolher o neo libera as contas do usuário para ele.
    fn bot_engine(&self, id: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        let store = self.store.read(cx);
        // A resposta vem junto da autorização de logins.
        let neo = store.bot_neo.get(id).copied()?;
        let (store, id) = (self.store.clone(), id.to_owned());
        let (label, tip) = if neo {
            (
                "BrowserOS neo",
                tr!(
                    "Este bot age nas suas contas pelo BrowserOS neo. Clique para voltar ao navegador do Flux.",
                    "This bot acts on your accounts through BrowserOS neo. Click to return to the Flux browser."
                ),
            )
        } else {
            (
                tr!("Navegador do Flux", "Flux browser"),
                tr!(
                    "Clique para liberar o BrowserOS neo: o bot passa a agir nas contas em que você está conectado nele.",
                    "Click to allow BrowserOS neo: the bot will act on the accounts you are signed into there."
                ),
            )
        };
        Some(
            components::button("bot-page-engine", theme, ButtonKind::Secondary, label)
                .debug_selector(|| "bot-page-engine".into())
                .when(neo, |b| b.text_color(rgb(theme.warn)))
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .on_click(move |_, _, cx| store.update(cx, |s, _| s.set_bot_neo(&id, !neo)))
                .into_any_element(),
        )
    }

    /// Autorização do bot para usar os logins salvos no navegador.
    pub(super) fn bot_logins(&self, id: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        let access = self.store.read(cx).bot_access.get(id).copied().flatten();
        if access.is_none() {
            let (store, id) = (self.store.clone(), id.to_owned());
            cx.defer(move |cx| store.update(cx, |s, _| s.ensure_bot_access(&id)));
        }
        access.map(|allowed| {
            let (store, id) = (self.store.clone(), id.to_owned());
            let (label, tip) = if allowed {
                (
                    tr!("Logins liberados", "Logins allowed"),
                    tr!(
                        "Este bot usa os seus logins salvos. Clique para revogar.",
                        "This bot uses your saved logins. Click to revoke."
                    ),
                )
            } else {
                (
                    tr!("Liberar logins", "Allow logins"),
                    tr!(
                        "Permitir que este bot use os logins salvos no navegador do Flux",
                        "Allow this bot to use the logins saved in the Flux browser"
                    ),
                )
            };
            components::button("bot-page-logins", theme, ButtonKind::Secondary, label)
                .debug_selector(|| "bot-page-logins".into())
                .when(allowed, |b| b.text_color(rgb(theme.warn)))
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .on_click(move |_, _, cx| store.update(cx, |s, _| s.set_bot_access(&id, !allowed)))
                .into_any_element()
        })
    }

    /// Uma linha só no cabeçalho do app: quem é o bot à esquerda, ações à direita.
    /// Abre o navegador ao lado da conversa.
    fn browser_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        icon_button(
            "bot-browser",
            theme,
            "globe",
            tr!("Ver o navegador  Ctrl+B", "Show the browser  Ctrl+B"),
        )
        .debug_selector(|| "bot-browser".into())
        .when(self.bot_browser_open, |b| b.bg(rgb(theme.raise)))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(|this, _, _, cx| this.toggle_review(cx)))
    }

    pub(super) fn bots_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let bar = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(6.))
            .pl_2();
        if !self.bot_chat_open {
            // Nova conversa geral: recomeça o contexto de todos os bots.
            let store = self.store.read(cx);
            let fresh: Vec<String> = store
                .assistant_thread_id
                .iter()
                .chain(store.bot_threads.iter().map(|bot| &bot.id))
                .filter(|id| {
                    store.chats.get(*id).is_some_and(|chat| {
                        chat.turns.iter().any(|t| t.number >= chat.context_from)
                            && !chat.turns.iter().any(|t| t.running)
                    })
                })
                .cloned()
                .collect();
            let target = self.store.clone();
            let off = fresh.is_empty();
            let (connected, privileged) = (store.connected, store.ui_privileged);
            let identity = assistant::assistant_header(
                self.current_assistant_mood(cx),
                &self.assistant_mascot,
                self.memory_open,
                self.vault_open,
                connected,
                privileged,
                theme,
                cx,
            );
            return bar
                .child(identity)
                .child(
                    components::button(
                        "bots-new-session",
                        theme,
                        ButtonKind::Secondary,
                        tr!("Nova conversa", "New chat"),
                    )
                    .debug_selector(|| "bots-new-session".into())
                    .when(off, |b| b.opacity(0.4))
                    .on_click(move |_, _, cx| {
                        target.update(cx, |s, _| {
                            for id in &fresh {
                                s.new_session(id);
                            }
                        })
                    }),
                )
                .child(self.browser_button(cx))
                .into_any_element();
        }
        let store = self.store.read(cx);
        let tid = self.page_thread(store);
        let (connected, privileged) = (store.connected, store.ui_privileged);
        let busy = tid
            .as_ref()
            .and_then(|id| store.chats.get(id))
            .is_some_and(|chat| chat.turns.iter().any(|turn| turn.running));
        let bot = self.bot_page.clone().filter(|id| Some(id) == tid.as_ref());
        let identity = match &bot {
            Some(id) => {
                let name = store
                    .bot_threads
                    .iter()
                    .find(|bot| &bot.id == id)
                    .map(|bot| bot.title.clone())
                    .unwrap_or_default();
                let (_, state) = bot_status(store, theme, Some(id));
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .child(self.pet_still(id, 28.))
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.5))
                            .text_color(rgb(theme.mut_))
                            .child(state),
                    )
                    .into_any_element()
            }
            None => assistant::assistant_header(
                self.current_assistant_mood(cx),
                &self.assistant_mascot,
                self.memory_open,
                self.vault_open,
                connected,
                privileged,
                theme,
                cx,
            ),
        };
        let edit = bot.clone().map(|id| {
            icon_button("bot-edit", theme, "settings", tr!("Editar bot", "Edit bot"))
                .debug_selector(|| "bot-edit".into())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_edit_bot(id.clone(), window, cx)
                }))
        });
        let logins = bot.as_ref().and_then(|id| self.bot_logins(id, cx));
        let engine = bot.as_ref().and_then(|id| self.bot_engine(id, cx));
        // Com o neo, o bot navega na janela do próprio neo: não há o que mostrar aqui.
        let neo = tid
            .as_ref()
            .is_some_and(|id| self.store.read(cx).bot_neo.get(id) == Some(&true));
        let browser = (!neo).then(|| self.browser_button(cx));
        let new_session = tid.map(|id| {
            let store = self.store.clone();
            components::button(
                "bot-new-session",
                theme,
                ButtonKind::Secondary,
                tr!("Nova conversa", "New chat"),
            )
            .debug_selector(|| "bot-new-session".into())
            .when(busy, |b| b.opacity(0.4))
            .tooltip(move |window, cx| {
                Tooltip::new(if busy {
                    tr!(
                        "Espere o bot terminar para começar outra conversa",
                        "Wait for the bot to finish before starting another chat"
                    )
                } else {
                    tr!(
                        "Começa sem o contexto anterior; o histórico continua guardado",
                        "Starts without the previous context; history is still kept"
                    )
                })
                .build(window, cx)
            })
            .when(!busy, |b| {
                b.on_click(move |_, _, cx| store.update(cx, |s, _| s.new_session(&id)))
            })
        });
        bar.child(identity)
            .children(edit)
            .children(engine)
            .children(logins)
            .children(new_session)
            .children(browser)
            .into_any_element()
    }

    /// O painel do Flux Bot aberto pelo botão de ajustes.
    pub(super) fn assistant_popovers(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = self.theme;
        let s = self.store.read(cx);
        let project = s
            .focused_project()
            .and_then(|pid| s.projects.iter().find(|p| p.id == pid).cloned());
        let (connected, privileged, memory_enabled) =
            (s.connected, s.ui_privileged, s.memory_enabled);
        let current = (self.memory_open || self.vault_open).then_some(self.vault_open);
        let still = self.exit_still(cx);
        let s = self.store.read(cx);
        let Some((vault_tab, opacity)) = self.leaving.borrow_mut().bot_panel.follow(current, still)
        else {
            return Vec::new();
        };
        let flux = s.assistant_thread_id.clone();
        let body = if !vault_tab {
            let (memories, error) = (s.memories.clone(), s.memory_error.clone());
            assistant::memory_popover(
                &memories,
                error.as_deref(),
                connected,
                privileged,
                memory_enabled,
                self.memory_scope,
                project.as_ref(),
                &self.memory_input,
                self.memory_edit_id.as_deref(),
                &self.memory_edit_input,
                theme,
                cx,
            )
        } else {
            let (entries, audit, status, error, projects, providers) = (
                s.vault_entries.clone(),
                s.vault_audit.clone(),
                s.vault_status.clone(),
                s.vault_error.clone(),
                s.projects.clone(),
                s.providers.clone(),
            );
            vault::vault_popover(
                &self.vault_form,
                &entries,
                &audit,
                &status,
                error.as_deref(),
                connected,
                privileged,
                project.as_ref(),
                &projects,
                &providers,
                theme,
                cx,
            )
        };
        // O acesso aos logins salvos vale em qualquer aba.
        let footer = flux.and_then(|id| self.logins_switch(&id, cx));
        let frame = panel::frame(theme, vault_tab, body, footer, cx).into_any_element();
        vec![self.fade(exit::entering(frame, "bot-panel-in"), opacity)]
    }

    pub(crate) fn show_memory_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        (self.memory_open, self.vault_open) = (true, false);
        self.vault_form.clear_secret(window, cx);
        self.store.update(cx, |s, _| s.refresh_memories());
        cx.notify();
    }

    pub(crate) fn show_vault_tab(&mut self, cx: &mut Context<Self>) {
        (self.memory_open, self.vault_open) = (false, true);
        self.vault_form.local_error = None;
        self.store.update(cx, |s, _| s.refresh_vault());
        cx.notify();
    }

    fn logins_switch(&self, id: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        let access = self.store.read(cx).bot_access.get(id).copied().flatten();
        if access.is_none() {
            let (store, id) = (self.store.clone(), id.to_owned());
            cx.defer(move |cx| store.update(cx, |s, _| s.ensure_bot_access(&id)));
        }
        let allowed = access?;
        let (store, id) = (self.store.clone(), id.to_owned());
        Some(
            div()
                .id("bot-page-logins")
                .debug_selector(|| "bot-page-logins".into())
                .flex()
                .items_center()
                .justify_between()
                .pt_2()
                .px_2()
                .border_t_1()
                .border_color(rgb(theme.line))
                .text_size(px(12.5))
                .cursor_pointer()
                .child(tr!(
                    "Usar meus logins do navegador",
                    "Use my browser logins"
                ))
                .child(components::switch_track(theme, allowed))
                .on_click(move |_, _, cx| store.update(cx, |s, _| s.set_bot_access(&id, !allowed)))
                .into_any_element(),
        )
    }

    pub(super) fn assistant_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let (assistant_tid, has_workspaces) = {
            let s = self.store.read(cx);
            let tid = self
                .page_thread(s)
                .filter(|id| s.threads.iter().any(|t| &t.id == id));
            (tid, !s.workspaces.is_empty())
        };

        let other = self
            .bot_page
            .as_ref()
            .filter(|id| Some(*id) == assistant_tid.as_ref())
            .cloned();
        let tasks_snap = assistant::AssistantTasksSnapshot::from_store(self.store.read(cx));
        // As pendências pertencem à visão do Flux Bot.
        let tasks = other.is_none().then(|| {
            assistant::attention_and_tasks_section(tasks_snap, self.assistant_tasks_open, theme, cx)
        });
        let tasks = tasks.flatten();

        // Conversas anteriores ficam recolhidas até serem pedidas.
        let older = assistant_tid.as_ref().and_then(|tid| {
            let chat = self.store.read(cx).chats.get(tid)?;
            let count = chat
                .turns
                .iter()
                .filter(|turn| turn.number < chat.context_from)
                .count();
            (count > 0).then(|| (tid.clone(), count))
        });
        let older = older.map(|(tid, count)| {
            older_link(self.show_older.contains(&tid), count)
                .text_color(rgb(theme.mut_))
                .hover(|d| d.text_color(rgb(theme.fg)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.show_older.remove(&tid) {
                        this.show_older.insert(tid.clone());
                    }
                    cx.notify();
                }))
        });
        // Bots criados têm o bicho sempre em cena; o Flux Bot já tem o mascote.
        let stage = self
            .bot_page
            .clone()
            .filter(|id| Some(id) == assistant_tid.as_ref())
            .map(|id| self.pet_stage(&id, cx));

        let body: AnyElement = match assistant_tid {
            Some(tid) => {
                let show_older = self.show_older.contains(&tid);
                self.thread_chat(
                    &tid,
                    |state| {
                        if !show_older {
                            let from = state.context_from;
                            state.turns.retain(|turn| turn.number >= from);
                        }
                        for turn in &mut state.turns {
                            let running = turn.running;
                            turn.items.retain(|item| {
                                !matches!(item, crate::state::Item::Permission { allowed, .. }
                                    if allowed.is_some() || !running)
                            });
                        }
                    },
                    cx,
                )
                .unwrap_or_else(|| {
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.5))
                        .text_color(rgb(theme.mut_))
                        .child(tr!("Carregando conversa…", "Loading chat…"))
                        .into_any_element()
                })
            }
            None => div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .px_6()
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.fg))
                        .child(tr!("Assistente global opcional", "Optional global assistant")),
                )
                .child(
                    div()
                        .max_w(px(420.))
                        .text_center()
                        .text_size(px(12.))
                        .text_color(rgb(theme.mut_))
                        .child(if has_workspaces {
                            tr!(
                                "Use # para citar um projeto. O que o bot deve lembrar fica em Memória.",
                                "Use # to mention a project. What the bot should remember lives in Memory."
                            )
                        } else {
                            tr!(
                                "Adicione pelo menos um projeto na barra lateral para iniciar uma conversa com o assistente global.",
                                "Add at least one project in the sidebar to start a chat with the global assistant."
                            )
                        }),
                )
                .when(has_workspaces, |el| {
                    el.child(
                        div()
                            .id("flux-start-assistant")
                            .px_4()
                            .py_2()
                            .rounded(px(crate::theme::radius::MD))
                            .bg(rgb(theme.fg))
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme.pane))
                            .cursor_pointer()
                            .hover(|h| h.opacity(0.9))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |s, cx| s.start_assistant_thread(cx));
                            }))
                            .child(tr!("Iniciar conversa", "Start chat")),
                    )
                })
                .into_any_element(),
        };

        let work = other.as_ref().map(|id| self.bot_work_summary(id, cx));
        let popovers = self.assistant_popovers(cx);

        let conversation = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .children(tasks)
            .children(work)
            .children(stage)
            .children(older)
            .child(div().flex().flex_col().flex_1().min_h_0().child(body))
            .children(popovers);

        conversation.into_any_element()
    }
}
