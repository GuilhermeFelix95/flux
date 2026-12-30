//! Vistas compactas para acompanhar a conversa do Flux Bot no painel e na janela.

use flux_protocol::{AgentState, Project, QueuedPrompt};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::Shell;
use crate::{
    blocks::chat::{format_queued_preview, markdown_text_view},
    components::{icon, icon_button},
    state::{Item, Store, visible_items},
    theme::Theme,
};

pub(super) struct BotConversation {
    store: Entity<Store>,
    shell: WeakEntity<Shell>,
    main: AnyWindowHandle,
    input: Entity<InputState>,
    scroll: ScrollHandle,
    scroll_version: u64,
    theme: Theme,
    standalone: bool,
    thread_id: Option<String>,
    project_id: Option<String>,
    project_picker_open: bool,
    queue_open: bool,
}

impl BotConversation {
    fn new(
        store: Entity<Store>,
        shell: WeakEntity<Shell>,
        main: AnyWindowHandle,
        theme: Theme,
        standalone: bool,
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
            main,
            input,
            scroll: ScrollHandle::new(),
            scroll_version: 0,
            theme,
            standalone,
            thread_id: None,
            project_id: None,
            project_picker_open: false,
            queue_open: false,
        }
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    fn close(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.standalone {
            window.remove_window();
        } else {
            let _ = self.shell.update(cx, |shell, cx| {
                shell.bot_panel_open = false;
                cx.notify();
            });
        }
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

    fn open_full_chat(&self, cx: &mut Context<Self>) {
        let shell = self.shell.clone();
        let thread_id = self.thread_id.clone();
        let _ = self.main.update(cx, |_, window, cx| {
            let _ = shell.update(cx, |shell, cx| {
                shell.close_settings(cx);
                shell.bot_panel_open = false;
                if let Some(id) = &thread_id {
                    shell.open_linked_thread(id, false, window, cx);
                    window.activate_window();
                    return;
                }
                shell.assistant_open = true;
                shell.store.update(cx, |store, _| {
                    store.ensure_assistant_loaded();
                    store.refresh_memories();
                    store.refresh_vault();
                });
                window.activate_window();
                cx.notify();
            });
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
                        .on_click(cx.listener(|this, _, _, cx| this.open_full_chat(cx))),
                    )
                    .child(
                        icon_button("flux-bot-close", theme, "x", "Fechar")
                            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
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
            .when(can_send, |view| {
                view.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .p_3()
                        .child(div().flex_1().min_w_0().child(Input::new(&self.input)))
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
    pub(super) fn show_bot_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_settings(cx);
        if let Some(open) = self.bot_window
            && open
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
        {
            return;
        }
        if self.bot_window_opening {
            return;
        }
        self.bot_window_opening = true;
        self.prepare_bot(cx);
        let store = self.store.clone();
        let shell = cx.weak_entity();
        let main = window.window_handle();
        let theme = self.theme;
        let bounds = Bounds::centered(None, size(px(650.), px(730.)), cx);
        let open = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Flux Bot".into()),
                    ..Default::default()
                }),
                app_id: Some(crate::app_id()),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| BotConversation::new(store, shell, main, theme, true, window, cx))
            },
        );
        cx.spawn_in(window, async move |this, cx| {
            let result = open.await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.bot_window_opening = false;
                match result {
                    Ok(window) => this.bot_window = Some(window),
                    Err(error) => {
                        eprintln!("janela Flux Bot: {error:#}");
                        this.bot_panel_open = true;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn prepare_bot(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| {
            store.ensure_assistant_loaded();
            cx.notify();
        });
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
            let main = window.window_handle();
            let panel = self.bot_panel.get_or_insert_with(|| {
                cx.new(|cx| BotConversation::new(store, shell, main, theme, false, window, cx))
            });
            panel.update(cx, |panel, cx| {
                panel.theme = theme;
                if panel.thread_id != self.bot_thread {
                    panel.thread_id.clone_from(&self.bot_thread);
                    panel.project_picker_open = false;
                    panel.queue_open = false;
                    panel
                        .input
                        .update(cx, |input, cx| input.set_value("", window, cx));
                    panel.scroll.scroll_to_bottom();
                }
            });
            return div()
                .absolute()
                .top_2()
                .bottom_2()
                .right_2()
                .w(px(370.))
                .max_w(relative(0.92))
                .rounded(px(10.))
                .border_1()
                .border_color(rgb(theme.line))
                .overflow_hidden()
                .child(panel.clone())
                .into_any_element();
        }

        div()
            .id("flux-bot-card")
            .absolute()
            .bottom_3()
            .right_3()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .rounded(px(8.))
            .bg(rgb(theme.raise))
            .border_1()
            .border_color(rgb(theme.line))
            .cursor_pointer()
            .hover(|card| card.border_color(rgb(theme.acc)))
            .on_click(cx.listener(|this, _, _, cx| {
                this.prepare_bot(cx);
                this.bot_thread = None;
                this.bot_panel_open = true;
                cx.notify();
            }))
            .child(icon("agent", 15., theme.acc))
            .child("Flux Bot")
            .into_any_element()
    }
}
