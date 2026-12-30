//! Vistas compactas para acompanhar a conversa do Flux Bot no painel.

use std::collections::HashMap;

use flux_protocol::{AgentState, Project, QueuedPrompt};
use gpui_kit::component::{
    input::{Input, InputEvent, InputState},
    tooltip::Tooltip,
};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{
    Shell,
    dictation::{BOT_OWNER, DictationView},
};
use crate::{
    blocks::chat::{
        BOT_MODEL_POPOVER, dictation_pill, format_queued_preview, markdown_text_view, model_button,
        thread_model_popover,
    },
    components::{icon, icon_button, icon_button_colored},
    state::{Item, Store, visible_items},
    theme::Theme,
};

pub(super) struct BotConversation {
    store: Entity<Store>,
    shell: WeakEntity<Shell>,
    input: Entity<InputState>,
    scroll: ScrollHandle,
    scroll_version: u64,
    theme: Theme,
    thread_id: Option<String>,
    project_id: Option<String>,
    project_picker_open: bool,
    queue_open: bool,
    /// Texto ainda não enviado de cada conversa, para trocar de bot sem perdê-lo.
    drafts: HashMap<Option<String>, String>,
    /// Ditado em andamento e a conversa dona dele.
    pub(super) dictation: Option<(Option<String>, DictationView)>,
}

impl BotConversation {
    fn new(
        store: Entity<Store>,
        shell: WeakEntity<Shell>,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Responder…"));
        cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.send(window, cx);
            }
        })
        .detach();
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        Self {
            store,
            shell,
            input,
            scroll: ScrollHandle::new(),
            scroll_version: 0,
            theme,
            thread_id: None,
            project_id: None,
            project_picker_open: false,
            queue_open: false,
            drafts: HashMap::new(),
            dictation: None,
        }
    }

    #[cfg(test)]
    pub(super) fn draft(&self, key: Option<&str>, cx: &App) -> String {
        if key == self.thread_id.as_deref() {
            return self.input.read(cx).value().to_string();
        }
        self.drafts
            .get(&key.map(str::to_owned))
            .cloned()
            .unwrap_or_default()
    }

    pub(super) fn input_focused(&self, window: &Window, cx: &App) -> bool {
        self.input.read(cx).focus_handle(cx).is_focused(window)
    }

    /// Texto ditado: entra no rascunho da conversa que ditou, mesmo se já trocou.
    pub(super) fn insert_spoken(
        &mut self,
        key: Option<String>,
        text: &str,
        send: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = key == self.thread_id;
        let mut next = if current {
            self.input.read(cx).value().to_string()
        } else {
            self.drafts.remove(&key).unwrap_or_default()
        };
        if !next.is_empty() && !next.ends_with(char::is_whitespace) {
            next.push(' ');
        }
        next.push_str(text);
        if !current {
            self.drafts.insert(key, next);
            return;
        }
        self.input
            .update(cx, |input, cx| input.set_value(next, window, cx));
        if send {
            self.send(window, cx);
        }
    }

    /// O `Shell` atualiza este painel, então a chamada sai depois deste evento.
    fn with_shell(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Shell, &str, &mut Window, &mut gpui_kit::Context<Shell>) + 'static,
    ) {
        let shell = self.shell.clone();
        let owner = format!(
            "{BOT_OWNER}{}",
            self.thread_id.as_deref().unwrap_or_default()
        );
        window.defer(cx, move |window, cx| {
            let _ = shell.update(cx, |shell, cx| f(shell, &owner, window, cx));
        });
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Gravando: o texto falado entra antes de enviar.
        if matches!(
            &self.dictation,
            Some((
                key,
                DictationView::Recording { .. } | DictationView::Transcribing
            )) if *key == self.thread_id
        ) {
            self.with_shell(window, cx, |shell, owner, window, cx| {
                shell.send_after_dictation(owner, window, cx);
            });
            return;
        }
        let mut text = self.input.read(cx).value().to_string();
        let store = self.store.read(cx);
        if !store.connected || text.trim().is_empty() {
            return;
        }
        let Some(thread) = self
            .thread_id
            .clone()
            .or_else(|| store.assistant_thread_id.clone())
        else {
            return;
        };
        if let Some(project) = store
            .projects
            .iter()
            .find(|project| Some(&project.id) == self.project_id.as_ref())
        {
            let mention = flux_protocol::encode_project_mention(&flux_protocol::ProjectMention {
                id: project.id.clone(),
                name: project.name.clone(),
            });
            text = format!("{mention} {text}");
        }
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.store.update(cx, |store, cx| {
            store.prompt(&thread, &text, &[]);
            cx.notify();
        });
        self.scroll.scroll_to_bottom();
    }

    fn close(&self, cx: &mut Context<Self>) {
        let _ = self.shell.update(cx, |shell, cx| {
            shell.bot_panel_open = false;
            cx.notify();
        });
    }

    fn queue_panel(
        &self,
        active: Option<&str>,
        queued: &[QueuedPrompt],
        projects: &[Project],
        needs_attention: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let next = queued.iter().position(|item| item.status != "sending");
        div()
            .absolute()
            .top(px(46.))
            .right_3()
            .left_3()
            .rounded(px(9.))
            .border_1()
            .border_color(rgb(theme.line))
            .bg(rgb(theme.pane))
            .shadow_lg()
            .child(
                div()
                    .id("flux-bot-queue-items")
                    .debug_selector(|| "flux-bot-queue-items".into())
                    .max_h(px(280.))
                    .overflow_y_scroll()
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when_some(active, |panel, text| {
                        panel.child(queue_row(
                            if needs_attention {
                                "Aguardando você"
                            } else {
                                "Em andamento"
                            },
                            format_queued_preview(text, projects),
                            theme.acc,
                            theme,
                        ))
                    })
                    .children(queued.iter().enumerate().map(|(index, item)| {
                        let label = match item.status.as_str() {
                            "sending" => "Enviando ao agente",
                            "awaiting_approval" if Some(index) == next => {
                                "Próxima · aguardando aprovação"
                            }
                            "awaiting_response" if Some(index) == next => {
                                "Próxima · aguardando resposta"
                            }
                            _ if Some(index) == next => "Próxima",
                            _ => "Na fila",
                        };
                        let thread_id = item.thread_id.clone();
                        let id = item.id.clone();
                        let row = queue_row(
                            label,
                            format_queued_preview(&item.text, projects),
                            theme.mut_,
                            theme,
                        );
                        row.when(item.status != "sending", |row| {
                            row.child(
                                icon_button(
                                    SharedString::from(format!("bot-queue-remove-{id}")),
                                    theme,
                                    "x",
                                    "Remover da fila",
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.store.update(cx, |store, cx| {
                                            store.dequeue_prompt(&thread_id, &id, cx);
                                        });
                                    },
                                )),
                            )
                        })
                    })),
            )
    }

    fn open_full_chat(&self, window: &mut Window, cx: &mut Context<Self>) {
        let thread_id = self.thread_id.clone();
        let _ = self.shell.update(cx, |shell, cx| match &thread_id {
            Some(id) => {
                shell.close_settings(cx);
                shell.bot_panel_open = false;
                shell.open_linked_thread(id, false, window, cx);
            }
            None => shell.open_bot_page(cx),
        });
    }
}

impl Render for BotConversation {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let store = self.store.read(cx);
        let id = self
            .thread_id
            .clone()
            .or_else(|| store.assistant_thread_id.clone());
        let load = id.as_ref().filter(|id| {
            store.connected
                && store.threads.iter().any(|thread| thread.id == **id)
                && !store.chats.contains_key(*id)
        });
        if let Some(id) = load {
            self.store.update(cx, |store, _| {
                store.ensure_chat_loaded(id);
            });
        }
        let store = self.store.read(cx);
        let thread = id
            .as_deref()
            .and_then(|id| store.threads.iter().find(|thread| thread.id == id));
        let chat = id.as_deref().and_then(|id| store.chats.get(id));
        let name = self
            .thread_id
            .as_ref()
            .and(thread)
            .map_or("Flux Bot", |thread| thread.title.as_str())
            .to_owned();
        let projects = store.projects.clone();
        let selected = projects
            .iter()
            .find(|p| Some(&p.id) == self.project_id.as_ref());
        let workspace_project = self
            .thread_id
            .as_ref()
            .and(thread)
            .and_then(|t| store.workspaces.iter().find(|w| w.id == t.workspace_id))
            .and_then(|w| projects.iter().find(|p| p.id == w.project_id));
        let project_label = selected
            .or(workspace_project)
            .map(|project| format!("#{}", project.name))
            .unwrap_or_else(|| "Projeto".into());
        let needs_attention = id.as_deref().is_some_and(|id| {
            store.attention.iter().any(|item| item.thread_id == id)
                || store.pending_questions.contains_key(id)
        });
        let active = chat
            .and_then(|chat| chat.turns.iter().rev().find(|turn| turn.running))
            .map(|turn| {
                turn.items
                    .iter()
                    .rev()
                    .find_map(|item| match item {
                        Item::User { text, .. } => Some(text.as_str()),
                        _ => None,
                    })
                    .unwrap_or(turn.prompt.as_str())
            });
        let queued = id
            .as_ref()
            .and_then(|id| store.queued_prompts.get(id))
            .map(Vec::as_slice)
            .unwrap_or_default();
        let queue_count = queued.len() + usize::from(active.is_some());
        let queue = (self.queue_open && queue_count > 0)
            .then(|| (active.map(str::to_owned), queued.to_vec()));
        let has_thread = thread.is_some();
        let can_send = store.connected && has_thread;
        let can_start = store.connected && !store.workspaces.is_empty();
        let activity = if !store.connected {
            "Sem conexão com o Flux"
        } else if needs_attention {
            "Aguardando sua intervenção"
        } else {
            match thread.map(|thread| thread.state) {
                Some(AgentState::Working) => "Trabalhando",
                Some(AgentState::WaitingApproval) => "Aguardando aprovação",
                Some(AgentState::Done) => "Última tarefa concluída",
                Some(AgentState::Error) => "A última tarefa falhou",
                _ => "Disponível",
            }
        };
        let version = chat.map_or(0, |chat| chat.version);
        if self.scroll_version != version {
            self.scroll_version = version;
            self.scroll.scroll_to_bottom();
        }

        let mut messages = Vec::new();
        if let Some(chat) = chat {
            for turn in &chat.turns {
                if !turn.prompt.trim().is_empty() {
                    let prompt = flux_protocol::label_project_mentions_with(&turn.prompt, |id| {
                        projects.iter().find(|p| p.id == id).map(|p| p.name.clone())
                    });
                    messages.push(message(prompt, theme).into_any_element());
                }
                for (index, item) in visible_items(&turn.items) {
                    let element = match item {
                        Item::Text(text) => div()
                            .min_w_0()
                            .child(markdown_text_view(
                                SharedString::from(format!(
                                    "bot-{}-{}-{index}",
                                    id.as_deref().unwrap_or_default(),
                                    turn.number
                                )),
                                text.into(),
                                turn.running,
                                13.,
                                theme,
                                Some(self.shell.clone()),
                            ))
                            .into_any_element(),
                        Item::User { text, .. } => message(text, theme).into_any_element(),
                        Item::Error(text) => div()
                            .text_color(rgb(theme.bad))
                            .child(text)
                            .into_any_element(),
                        Item::Notice(text) => div()
                            .text_color(rgb(theme.mut_))
                            .child(text)
                            .into_any_element(),
                        _ => continue,
                    };
                    messages.push(element);
                }
            }
        }

        let queue_panel = queue.map(|(active, queued)| {
            self.queue_panel(active.as_deref(), &queued, &projects, needs_attention, cx)
        });
        div()
            .id("flux-bot-conversation")
            .relative()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rgb(theme.bg))
            .text_color(rgb(theme.fg))
            .text_size(px(13.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(theme.line))
                    .child(icon("agent", 16., theme.acc))
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child(name))
                    .when(queue_count > 0, |head| {
                        head.child(
                            div()
                                .id("flux-bot-queue")
                                .debug_selector(|| "flux-bot-queue".into())
                                .px_2()
                                .py_1()
                                .rounded(px(5.))
                                .bg(rgb(theme.raise))
                                .cursor_pointer()
                                .hover(|button| button.bg(rgb(theme.hover)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.queue_open = !this.queue_open;
                                    cx.notify();
                                }))
                                .child(format!("Fila · {queue_count}")),
                        )
                    })
                    .child(
                        icon_button(
                            "flux-bot-full-chat",
                            theme,
                            "panel-right",
                            "Abrir conversa completa",
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_full_chat(window, cx)),
                        ),
                    )
                    .child(
                        icon_button("flux-bot-close", theme, "x", "Fechar")
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                    ),
            )
            .child(
                div()
                    .id("flux-bot-log")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_3()
                    .children(messages)
                    .when(!has_thread, |log| {
                        log.child(div().text_color(rgb(theme.mut_)).child(if can_start {
                            "Inicie uma conversa com o Flux Bot."
                        } else {
                            "Conecte o Flux e adicione um projeto para começar."
                        }))
                    }),
            )
            .child(
                div()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(rgb(theme.line))
                    .text_color(rgb(theme.mut_))
                    .child(activity),
            )
            .when(can_send && self.thread_id.is_none(), |view| {
                view.child(
                    div()
                        .id("flux-bot-project")
                        .mx_3()
                        .px_2()
                        .py_1()
                        .text_color(rgb(theme.acc))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.project_picker_open = !this.project_picker_open;
                            cx.notify();
                        }))
                        .child(project_label.clone()),
                )
                .when(self.project_picker_open, |view| {
                    let choices = std::iter::once((None, "Sem projeto explícito".to_owned()))
                        .chain(
                            projects
                                .into_iter()
                                .map(|p| (Some(p.id), format!("#{}", p.name))),
                        );
                    view.child(
                        div()
                            .id("flux-bot-project-picker")
                            .max_h(px(125.))
                            .overflow_y_scroll()
                            .px_3()
                            .children(choices.enumerate().map(|(index, (id, label))| {
                                div()
                                    .id(("flux-bot-project-option", index))
                                    .px_2()
                                    .py_1()
                                    .cursor_pointer()
                                    .hover(|row| row.bg(rgb(theme.hover)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.project_id = id.clone();
                                        this.project_picker_open = false;
                                        cx.notify();
                                    }))
                                    .child(label)
                            })),
                    )
                })
            })
            .when(can_send && self.thread_id.is_some(), |view| {
                view.child(
                    div()
                        .px_3()
                        .text_color(rgb(theme.mut_))
                        .child(project_label.clone()),
                )
            })
            .children(
                self.dictation
                    .as_ref()
                    .filter(|(key, _)| *key == self.thread_id)
                    .map(|(_, view)| dictation_pill(view, theme)),
            )
            .when(can_send, |view| {
                let recording = matches!(
                    &self.dictation,
                    Some((key, DictationView::Recording { .. })) if *key == self.thread_id
                );
                view.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .p_3()
                        .child(div().flex_1().min_w_0().child(Input::new(&self.input)))
                        .child(
                            icon_button_colored(
                                "flux-bot-mic",
                                theme,
                                if recording { "stop" } else { "mic" },
                                if recording { theme.bad } else { theme.mut_ },
                                if recording {
                                    "Parar e transcrever · Esc descarta"
                                } else {
                                    "Ditar  Ctrl+Shift+M"
                                },
                            )
                            .debug_selector(|| "flux-bot-mic".into())
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.with_shell(window, cx, |shell, owner, window, cx| {
                                        shell.toggle_dictation(owner, window, cx);
                                    });
                                },
                            )),
                        )
                        .child(
                            icon_button("flux-bot-send", theme, "arrow-up", "Enviar")
                                .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                        ),
                )
            })
            .when(
                !has_thread && self.thread_id.is_none() && can_start,
                |view| {
                    view.child(
                        div()
                            .id("flux-bot-start")
                            .mx_3()
                            .mb_3()
                            .p_2()
                            .rounded(px(6.))
                            .bg(rgb(theme.raise))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store
                                    .update(cx, |store, cx| store.start_assistant_thread(cx));
                            }))
                            .child("Iniciar conversa"),
                    )
                },
            )
            .children(queue_panel)
    }
}

fn queue_row(label: &'static str, text: String, color: u32, theme: Theme) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(6.))
        .bg(rgb(theme.raise))
        .p_2()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().text_color(rgb(color)).text_size(px(11.)).child(label))
                .child(div().truncate().child(if text.is_empty() {
                    "Mensagem com anexos".into()
                } else {
                    text
                })),
        )
}

fn message(text: String, theme: Theme) -> Div {
    div()
        .self_end()
        .max_w(relative(0.94))
        .px_3()
        .py_2()
        .rounded(px(8.))
        .bg(rgb(theme.raise))
        .child(text)
}

impl Shell {
    /// Flux Bot na área principal, como um projeto aberto; o painel compacto fica à parte.
    pub(super) fn open_bot_page(&mut self, cx: &mut Context<Self>) {
        self.close_settings(cx);
        self.bot_panel_open = false;
        self.assistant_open = true;
        self.store.update(cx, |store, cx| {
            store.ensure_assistant_loaded();
            store.refresh_memories();
            store.refresh_vault();
            cx.notify();
        });
        cx.notify();
    }

    fn prepare_bot(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| {
            store.ensure_assistant_loaded();
            cx.notify();
        });
    }

    /// Botão e seletor de modelo da conversa aberta no painel compacto.
    fn bot_model_picker(&mut self, cx: &mut Context<Self>) -> (Option<Div>, Option<AnyElement>) {
        let handle = self.store.clone();
        let store = handle.read(cx);
        let id = self
            .bot_thread
            .clone()
            .or_else(|| store.assistant_thread_id.clone());
        let Some(thread) = id
            .as_ref()
            .and_then(|id| store.threads.iter().find(|thread| thread.id == *id))
            .cloned()
        else {
            return (None, None);
        };
        let Some(chat_state) = store.chats.get(&thread.id).cloned() else {
            return (None, None);
        };
        let providers = store.providers.clone();
        let orchestrators = store.orchestrators.clone();
        let active = store.thread_orchestrators.get(&thread.id).cloned();
        let model_cache = store.model_cache.clone();
        let open = self.open_config.clone();
        let theme = self.theme;
        let button = model_button(
            &chat_state,
            &thread,
            orchestrators
                .iter()
                .find(|spec| Some(&spec.id) == active.as_ref()),
            &handle,
            open.as_ref(),
            BOT_MODEL_POPOVER,
            theme,
            cx,
        )
        .debug_selector(|| "flux-bot-model".into());
        // Autorização por bot para usar os logins salvos no navegador.
        let access = handle
            .read(cx)
            .bot_access
            .get(&thread.id)
            .copied()
            .flatten();
        if access.is_none() {
            let (store, id) = (handle.clone(), thread.id.clone());
            cx.defer(move |cx| store.update(cx, |s, _| s.ensure_bot_access(&id)));
        }
        let logins = access.map(|allowed| {
            let (store, id) = (handle.clone(), thread.id.clone());
            div()
                .id("flux-bot-logins")
                .debug_selector(|| "flux-bot-logins".into())
                .flex_none()
                .px_2()
                .py(px(3.))
                .rounded(px(6.))
                .text_size(px(11.))
                .text_color(rgb(if allowed { theme.warn } else { theme.mut_ }))
                .cursor_pointer()
                .hover(|b| b.bg(rgb(theme.hover)))
                .tooltip(|window, cx| {
                    Tooltip::new("Permitir que este bot use os logins salvos no navegador do Flux")
                        .build(window, cx)
                })
                .child(if allowed {
                    "Meus logins: sim"
                } else {
                    "Meus logins: não"
                })
                .on_click(move |_, _, cx| {
                    store.update(cx, |s, _| s.set_bot_access(&id, !allowed));
                })
        });
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2()
            .pb_2()
            .child(button)
            .children(logins);
        let popover = open
            .filter(|(id, kind)| *id == thread.id && kind == BOT_MODEL_POPOVER)
            .map(|_| {
                thread_model_popover(
                    &chat_state,
                    &thread,
                    &providers,
                    &orchestrators,
                    active.as_deref(),
                    &model_cache,
                    self.browse_provider.as_deref(),
                    self.browse_orchestrator.as_deref(),
                    self.config_anim,
                    &self.model_search,
                    &handle,
                    theme,
                    cx,
                )
            });
        (Some(bar), popover)
    }

    /// `None` é o Flux Bot; os demais são os bots criados por ele.
    pub(super) fn open_bot_chat(&mut self, thread: Option<String>, cx: &mut Context<Self>) {
        match &thread {
            Some(id) => {
                if !self.bot_dock.contains(id) {
                    self.bot_dock.push(id.clone());
                }
                self.store.update(cx, |store, _| {
                    store.ensure_chat_loaded(id);
                });
            }
            None => self.prepare_bot(cx),
        }
        self.bot_thread = thread;
        self.bot_panel_open = true;
        cx.notify();
    }

    /// Um cartão por bot aberto, mais os que esperam o usuário.
    fn bot_chips(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = self.theme;
        let store = self.store.read(cx);
        let waiting = |id: &str| {
            store.attention.iter().any(|item| item.thread_id == id)
                || store.pending_questions.contains_key(id)
        };
        let status = |id: Option<&str>| {
            let state = id
                .and_then(|id| {
                    store
                        .bot_threads
                        .iter()
                        .chain(store.threads.iter())
                        .find(|thread| thread.id == id)
                })
                .map(|thread| thread.state);
            if id.is_some_and(waiting) {
                (theme.warn, "Aguardando você")
            } else {
                match state {
                    Some(AgentState::Working) => (theme.acc, "Trabalhando"),
                    Some(AgentState::WaitingApproval) => (theme.warn, "Aguardando você"),
                    Some(AgentState::Done) => (theme.ok, "Concluído"),
                    Some(AgentState::Error) => (theme.bad, "Falhou"),
                    _ => (theme.mut_, "Disponível"),
                }
            }
        };
        let flux = (
            None,
            "Flux Bot".to_owned(),
            status(store.assistant_thread_id.as_deref()),
        );
        // Ordem de abertura; quem só precisa de atenção entra no fim.
        let opened = self
            .bot_dock
            .iter()
            .filter_map(|id| store.bot_threads.iter().find(|bot| bot.id == *id));
        let calling = store
            .bot_threads
            .iter()
            .filter(|bot| !self.bot_dock.contains(&bot.id) && waiting(&bot.id));
        let entries: Vec<_> = std::iter::once(flux)
            .chain(opened.chain(calling).map(|bot| {
                (
                    Some(bot.id.clone()),
                    bot.title.clone(),
                    status(Some(&bot.id)),
                )
            }))
            .collect();
        entries
            .into_iter()
            .map(|(id, name, (color, state))| {
                let selected = self.bot_panel_open && self.bot_thread == id;
                let key = id
                    .as_ref()
                    .map_or_else(|| "flux-bot-card".to_owned(), |id| format!("bot-chip-{id}"));
                let selector = key.clone();
                let (open, dismiss) = (id.clone(), id.clone());
                div()
                    .id(SharedString::from(key))
                    .debug_selector(move || selector)
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .max_w(px(240.))
                    .px_3()
                    .py_1()
                    .rounded(px(8.))
                    .bg(rgb(theme.raise))
                    .border_1()
                    .border_color(rgb(if selected { theme.acc } else { theme.line }))
                    .cursor_pointer()
                    .hover(|chip| chip.border_color(rgb(theme.acc)))
                    .tooltip(move |window, cx| Tooltip::new(state).build(window, cx))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.open_bot_chat(open.clone(), cx)),
                    )
                    .child(div().flex_none().size(px(7.)).rounded_full().bg(rgb(color)))
                    .child(div().min_w_0().truncate().child(name))
                    .children(dismiss.map(|id| {
                        icon_button(
                            SharedString::from(format!("bot-chip-close-{id}")),
                            theme,
                            "x",
                            "Tirar da pilha",
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.bot_dock.retain(|open| *open != id);
                            if this.bot_thread.as_deref() == Some(&id) {
                                this.bot_thread = None;
                                this.bot_panel_open = false;
                            }
                            cx.notify();
                        }))
                    }))
                    .into_any_element()
            })
            .collect()
    }

    pub(super) fn bot_surface(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        if self.bot_panel_open {
            let store = self.store.clone();
            let shell = cx.weak_entity();
            let panel = self.bot_panel.get_or_insert_with(|| {
                cx.new(|cx| BotConversation::new(store, shell, theme, window, cx))
            });
            panel.update(cx, |panel, cx| {
                panel.theme = theme;
                if panel.thread_id != self.bot_thread {
                    let draft = panel.input.read(cx).value().to_string();
                    panel.drafts.insert(panel.thread_id.clone(), draft);
                    panel.thread_id.clone_from(&self.bot_thread);
                    let draft = panel.drafts.remove(&panel.thread_id).unwrap_or_default();
                    panel.project_picker_open = false;
                    panel.queue_open = false;
                    panel
                        .input
                        .update(cx, |input, cx| input.set_value(draft, window, cx));
                    panel.scroll.scroll_to_bottom();
                }
            });
            let panel = panel.clone();
            let (bar, popover) = self.bot_model_picker(cx);
            let chips = self.bot_chips(cx);
            // Só há o que alternar com mais de um bot.
            let switcher = (chips.len() > 1).then(|| {
                div()
                    .id("bot-switcher")
                    .flex()
                    .flex_none()
                    .flex_wrap()
                    .gap_1()
                    .max_h(px(96.))
                    .overflow_y_scroll()
                    .p_2()
                    .border_b_1()
                    .border_color(rgb(theme.line))
                    .children(chips)
            });
            // Com reserva, o painel cabe nela e começa abaixo do card de alterações.
            let (width, top) = match (self.gutter, self.tabbar_edge) {
                (true, super::TabbarEdge::Top) => (340., 104.),
                (true, _) => (340., 56.),
                (false, _) => (370., 8.),
            };
            return div()
                .absolute()
                .top(px(top))
                .bottom_2()
                .right_2()
                .w(px(width))
                .max_w(relative(0.92))
                .child(
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .rounded(px(10.))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .bg(rgb(theme.bg))
                        .overflow_hidden()
                        .children(switcher)
                        .child(div().flex_1().min_h_0().child(panel))
                        .children(bar),
                )
                // Âncora fora do recorte: o seletor é mais largo que o painel.
                .children(popover.map(|popover| {
                    div()
                        .absolute()
                        .right_0()
                        .bottom(px(-36.))
                        .w(px(510.))
                        .h(px(420.))
                        .child(popover)
                }))
                .into_any_element();
        }

        // De baixo para cima: o Flux Bot fica sempre no canto.
        div()
            .id("bot-dock")
            .absolute()
            .bottom_3()
            .right_3()
            .flex()
            .flex_col_reverse()
            .items_end()
            .gap_2()
            .max_h(px(320.))
            .overflow_y_scroll()
            .children(self.bot_chips(cx))
            .into_any_element()
    }
}
