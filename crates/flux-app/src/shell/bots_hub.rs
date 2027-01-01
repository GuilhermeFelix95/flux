//! Central de bots: um chat só com todos, ou a conversa de um deles.
//! Bots são identificados por `Option<String>`: `None` é o Flux Bot.

use super::sidebar::{TREE_END, tree_branch};
use super::*;
use crate::blocks::chat::{MODEL_POPOVER, markdown_text_view, model_button, thread_model_popover};
use crate::components::{self, ButtonKind, dot, hover_action, icon, spinner, state_glyph, tray};
use crate::state::{Item, visible_items};
use crate::theme::{MONO_FONT, radius, size};
use flux_protocol::{tr, trf};

/// Turnos mais recentes mostrados no chat único.
const TIMELINE: usize = 60;

fn modes() -> [(&'static str, &'static str); 3] {
    [
        ("ask", tr!("Sempre perguntar", "Always ask")),
        ("auto_edit", tr!("Aceitar edições", "Accept edits")),
        ("autonomous", tr!("Permitir tudo", "Allow everything")),
    ]
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BotsMenu {
    Project,
    Mode,
}

pub(super) struct BotRef {
    pub bot: Option<String>,
    pub thread: Option<String>,
    pub name: String,
}

/// Todos os bots, na ordem de criação; o Flux Bot vem primeiro.
pub(super) fn all_bots(store: &Store) -> Vec<BotRef> {
    let flux = BotRef {
        bot: None,
        thread: store.assistant_thread_id.clone(),
        name: "Flux Bot".into(),
    };
    std::iter::once(flux)
        .chain(store.bot_threads.iter().map(|bot| BotRef {
            bot: Some(bot.id.clone()),
            thread: Some(bot.id.clone()),
            name: bot.title.clone(),
        }))
        .collect()
}

fn pending_permissions(store: &Store, thread: &str) -> Vec<(u64, String)> {
    let Some(chat) = store.chats.get(thread) else {
        return Vec::new();
    };
    chat.turns
        .iter()
        .filter(|turn| turn.running)
        .flat_map(|turn| &turn.items)
        .filter_map(|item| match item {
            Item::Permission {
                request_id,
                title,
                allowed: None,
            } => Some((*request_id, title.clone())),
            _ => None,
        })
        .collect()
}

/// Pedido que só a conversa do bot sabe responder.
fn blocked_elsewhere(store: &Store, thread: &str) -> Option<&'static str> {
    let filled = |len: Option<usize>| len.is_some_and(|len| len > 0);
    if store.pending_questions.contains_key(thread) {
        Some(tr!("fez uma pergunta", "asked a question"))
    } else if filled(store.pending_credentials.get(thread).map(Vec::len)) {
        Some(tr!("pede uma credencial", "requests a credential"))
    } else if filled(store.pending_vault_approvals.get(thread).map(Vec::len)) {
        Some(tr!(
            "espera autorização do cofre",
            "waits for vault authorization"
        ))
    } else if filled(store.pending_worktrees.get(thread).map(Vec::len)) {
        Some(tr!(
            "espera aprovar uma worktree",
            "waits to approve a worktree"
        ))
    } else {
        None
    }
}

fn needs_user(store: &Store, thread: &str) -> bool {
    !pending_permissions(store, thread).is_empty() || blocked_elsewhere(store, thread).is_some()
}

/// `@A @B pedido`: os bots citados no começo e o pedido. O nome mais longo vence.
fn mentioned(text: &str, names: &[(Option<String>, String)]) -> (Vec<Option<String>>, String) {
    let mut rest = text.trim_start();
    let mut bots = Vec::new();
    while let Some(after) = rest.strip_prefix('@') {
        let found = names
            .iter()
            .filter(|(_, name)| {
                let tail = after.get(name.len()..);
                after
                    .get(..name.len())
                    .is_some_and(|head| head.to_lowercase() == name.to_lowercase())
                    && tail.is_some_and(|t| t.is_empty() || t.starts_with(char::is_whitespace))
            })
            .max_by_key(|(_, name)| name.len());
        let Some((bot, name)) = found else {
            break;
        };
        if !bots.contains(bot) {
            bots.push(bot.clone());
        }
        rest = after[name.len()..].trim_start();
    }
    (bots, rest.trim_end().to_owned())
}

struct Entry {
    thread: String,
    name: String,
    project: Option<String>,
    number: u32,
    at: i64,
    prompt: String,
    running: bool,
    tool: Option<String>,
    items: Vec<(usize, Item)>,
    /// Bots que receberam este mesmo pedido; vazio quando a bolha já apareceu.
    to: Vec<String>,
}

/// Os turnos de todos os bots, do mais antigo ao mais novo.
fn timeline(store: &Store, older: bool) -> Vec<Entry> {
    let project_name = |id: &str| {
        store
            .projects
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.name.clone())
    };
    let mut entries = Vec::new();
    for bot in all_bots(store) {
        let Some(thread) = bot.thread else {
            continue;
        };
        let Some(chat) = store.chats.get(&thread) else {
            continue;
        };
        let home = store
            .threads
            .iter()
            .find(|t| t.id == thread)
            .and_then(|t| store.project_of(Some(&t.workspace_id)))
            .and_then(project_name);
        let from = if older { 0 } else { chat.context_from };
        for turn in chat.turns.iter().filter(|turn| turn.number >= from) {
            let cited = flux_protocol::project_mentions(&turn.prompt)
                .first()
                .and_then(|mention| project_name(&mention.1.id));
            entries.push(Entry {
                thread: thread.clone(),
                name: bot.name.clone(),
                project: cited.or_else(|| home.clone()),
                number: turn.number,
                at: turn.started_at.unwrap_or_default(),
                prompt: flux_protocol::label_project_mentions_with(&turn.prompt, project_name),
                running: turn.running,
                tool: turn.items.iter().rev().find_map(|item| match item {
                    Item::Tool { title, .. } => Some(title.clone()),
                    _ => None,
                }),
                items: visible_items(&turn.items),
                to: match &bot.bot {
                    Some(_) => vec![bot.name.clone()],
                    None => vec![String::new()],
                },
            });
        }
    }
    entries.sort_by_key(|entry| entry.at);
    // O mesmo pedido enviado a vários bots aparece uma vez só.
    for index in 1..entries.len() {
        let (before, after) = entries.split_at_mut(index);
        let entry = &mut after[0];
        let first = before.iter_mut().rev().find(|other| {
            !other.to.is_empty()
                && other.thread != entry.thread
                && other.prompt == entry.prompt
                && (entry.at - other.at).abs() <= 5
        });
        if let Some(first) = first {
            first.to.append(&mut entry.to);
        }
    }
    let skip = entries.len().saturating_sub(TIMELINE);
    entries.split_off(skip)
}

fn bubble(theme: Theme) -> Div {
    div()
        .self_end()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.))
        .max_w(relative(0.8))
        .px_3()
        .py_2()
        .rounded(px(radius::LG))
        .bg(rgb(theme.raise))
}

fn chip(theme: Theme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.))
        .h(px(24.))
        .px_2()
        .rounded(px(radius::SM))
        .bg(rgb(theme.pane))
        .border_1()
        .border_color(rgb(theme.line))
        .text_size(px(12.))
        .text_color(rgb(theme.fg))
}

/// Chave em `show_older` para o chat com todos.
const ALL_OLDER: &str = "*";

pub(super) fn older_link(open: bool, count: usize) -> Stateful<Div> {
    div()
        .id("bot-older")
        .debug_selector(|| "bot-older".into())
        .flex()
        .flex_none()
        .justify_center()
        .py_1()
        .text_size(px(11.5))
        .cursor_pointer()
        .child(if open {
            tr!("Ocultar conversas anteriores", "Hide earlier chats").to_owned()
        } else {
            trf!(
                "Ver conversas anteriores ({count})",
                "Show earlier chats ({count})"
            )
        })
}

pub(super) fn avatar(theme: Theme, name: &str, side: f32) -> Div {
    components::square(theme, name)
        .size(px(side))
        .rounded(px(radius::MD))
        .border_1()
        .border_color(rgb(theme.line))
}

impl Shell {
    /// Entrada da barra lateral: a central abre no chat com todos.
    pub(super) fn open_bot_page(&mut self, cx: &mut Context<Self>) {
        self.close_settings(cx);
        self.assistant_open = true;
        self.bot_chat_open = false;
        self.memory_open = false;
        self.vault_open = false;
        self.bots_menu = None;
        self.store.update(cx, |store, cx| {
            store.ensure_assistant_loaded();
            store.refresh_memories();
            store.refresh_vault();
            cx.notify();
        });
        self.bots_scroll.scroll_to_bottom();
        cx.notify();
    }

    /// O chat único junta o histórico de todos os bots.
    pub(super) fn sync_bots(&mut self, cx: &mut Context<Self>) {
        if !self.assistant_open {
            return;
        }
        let store = self.store.read(cx);
        if !store.connected {
            return;
        }
        let missing: Vec<String> = all_bots(store)
            .into_iter()
            .filter_map(|bot| bot.thread)
            .filter(|id| !store.chats.contains_key(id))
            .collect();
        if !missing.is_empty() {
            self.store.update(cx, |store, _| {
                for id in missing {
                    store.ensure_chat_loaded(&id);
                }
            });
        }
    }

    /// Conversa só com um bot.
    pub(super) fn open_bot_chat(&mut self, bot: Option<String>, cx: &mut Context<Self>) {
        if let Some(id) = &bot {
            self.store.update(cx, |store, _| {
                store.ensure_chat_loaded(id);
                store.load_bot_work(id);
            });
        }
        if self.bot_page != bot {
            self.memory_open = false;
            self.vault_open = false;
        }
        self.bots_menu = None;
        self.bot_page = bot;
        self.bot_chat_open = true;
        cx.notify();
    }

    fn show_all_bots(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bot_chat_open = false;
        self.memory_open = false;
        self.vault_open = false;
        self.vault_form.clear_secret(window, cx);
        self.bots_scroll.scroll_to_bottom();
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// `#` no fim do texto abre o seletor de projeto.
    pub(super) fn bots_typed(&mut self, cx: &mut Context<Self>) {
        if self.bots_task.read(cx).value().ends_with('#') {
            self.bots_menu = Some(BotsMenu::Project);
        } else if self.bots_menu == Some(BotsMenu::Project) {
            self.bots_menu = None;
        }
        cx.notify();
    }

    fn pick_project(
        &mut self,
        project: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bots_project = project;
        self.bots_menu = None;
        self.bots_task.update(cx, |input, cx| {
            let text = input.value().to_string();
            if let Some(text) = text.strip_suffix('#') {
                input.set_value(text.to_owned(), window, cx);
            }
            input.focus(window, cx);
        });
        cx.notify();
    }

    /// Envia o pedido aos bots citados com `@`, ou ao Flux Bot.
    pub(super) fn send_to_bots(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.bots_task.read(cx).value().to_string();
        let store = self.store.read(cx);
        if !store.connected {
            return;
        }
        let names: Vec<_> = all_bots(store)
            .into_iter()
            .map(|b| (b.bot, b.name))
            .collect();
        let (mut targets, mut text) = mentioned(&value, &names);
        // Um `@` que não nomeia ninguém não pode virar pedido ao Flux Bot:
        // o Enter completa o primeiro nome sugerido.
        if let Some(typed) = text.strip_prefix('@') {
            let typed = typed.to_lowercase();
            if let Some((_, name)) = names
                .iter()
                .find(|(_, name)| name.to_lowercase().starts_with(&typed))
            {
                let done = value.trim_end().strip_suffix(&text).unwrap_or("");
                let completed = format!("{done}@{name} ");
                self.bots_task
                    .update(cx, |input, cx| input.set_value(completed, window, cx));
                cx.notify();
            }
            return;
        }
        if text.is_empty() {
            return;
        }
        if targets.is_empty() {
            targets.push(None);
        }
        let assistant = store.assistant_thread_id.clone();
        let threads: Vec<String> = targets
            .iter()
            .filter_map(|bot| bot.clone().or_else(|| assistant.clone()))
            .collect();
        // Sem conversa do Flux Bot: abre-a para ser iniciada, sem perder o texto.
        if threads.len() < targets.len() {
            self.open_bot_chat(None, cx);
            return;
        }
        if let Some(project) = store
            .projects
            .iter()
            .find(|p| Some(&p.id) == self.bots_project.as_ref())
        {
            let mention = flux_protocol::encode_project_mention(&flux_protocol::ProjectMention {
                id: project.id.clone(),
                name: project.name.clone(),
            });
            text = format!("{mention} {text}");
        }
        self.store.update(cx, |store, cx| {
            for thread in &threads {
                store.prompt(thread, &text, &[]);
            }
            cx.notify();
        });
        self.bots_task
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.bots_menu = None;
        self.bots_scroll.scroll_to_bottom();
        cx.notify();
    }

    /// `Esc` fecha o menu ou volta ao chat com todos.
    pub(super) fn bots_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.assistant_open
            || self.settings_open
            || self.has_modal_overlay()
            || event.keystroke.modifiers.modified()
            || event.keystroke.key != "escape"
        {
            return false;
        }
        if self.bots_menu.take().is_some() {
            cx.notify();
        } else if self.bot_chat_open {
            self.show_all_bots(window, cx);
        } else {
            return false;
        }
        true
    }

    /// "Bots" abre o chat com todos; cada bot é um ramo que abre só a conversa dele.
    pub(super) fn bots_entry(&self, wide: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let store = self.store.read(cx);
        let bots = all_bots(store);
        let waiting = bots
            .iter()
            .filter_map(|bot| bot.thread.as_deref())
            .filter(|thread| needs_user(store, thread))
            .count();
        let open = self.assistant_open && !self.settings_open;
        let entry = row(
            "flux-assistant-entry",
            theme,
            open && (!self.bot_chat_open || self.bot_page.is_none()),
        )
        .debug_selector(|| "flux-assistant-entry".into())
        .when(!wide, |r| r.px_0().justify_center())
        .on_click(cx.listener(|this, _, window, cx| {
            this.vault_form.clear_secret(window, cx);
            this.open_bot_page(cx);
            this.focus.focus(window, cx);
        }))
        .child(
            div()
                .flex()
                .flex_none()
                .justify_center()
                .w(px(18.))
                .child(icon("agent", 14., theme.mut_)),
        )
        .when(wide, |r| {
            r.child(div().flex_1().child("Flux Bot"))
                .when(waiting > 0, |r| {
                    r.child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme.warn))
                            .child(trf!("{waiting} esperando", "{waiting} waiting")),
                    )
                })
        })
        // Pendências das conversas, que não são de um bot, viram só o ponto.
        .when(
            waiting == 0 && assistant::attention_count(store) > 0 || !wide && waiting > 0,
            |r| r.child(dot(theme.warn)),
        );
        let mut rows = vec![entry.into_any_element()];
        if wide {
            // O Flux Bot é a própria entrada; os ramos são os bots criados.
            let created: Vec<_> = bots.into_iter().filter(|bot| bot.bot.is_some()).collect();
            let count = created.len();
            for (index, bot) in created.into_iter().enumerate() {
                let on = open && self.bot_chat_open && self.bot_page == bot.bot;
                // Mesmo indicador das conversas; pendência do bot fica em amarelo.
                let (color, _) = super::bots_page::bot_status(store, theme, bot.thread.as_deref());
                let glyph = if color == Some(theme.warn) {
                    Some(dot(theme.warn).into_any_element())
                } else {
                    bot.thread.as_deref().and_then(|id| {
                        let thread = store
                            .bot_threads
                            .iter()
                            .chain(store.threads.iter())
                            .find(|thread| thread.id == id)?;
                        let finished = store.finished_at.get(id).copied();
                        state_glyph(theme, id, thread.state, finished)
                    })
                };
                // A lixeira aparece à esquerda do indicador, sem cobri-lo.
                let trash_right = if glyph.is_some() { 20. } else { 4. };
                let selector = format!("bot-tab-{}", bot.bot.as_deref().unwrap_or_default());
                let target = bot.bot.clone();
                let child = row(SharedString::from(selector.clone()), theme, on)
                    .debug_selector(move || selector)
                    .relative()
                    .ml(px(TREE_END))
                    .pl(px(7.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.vault_form.clear_secret(window, cx);
                        this.open_bot_page(cx);
                        this.open_bot_chat(target.clone(), cx);
                        this.focus.focus(window, cx);
                    }))
                    .children(bot.bot.as_deref().map(|id| self.pet_still(id, 18.)))
                    .child(div().flex_1().min_w_0().truncate().child(bot.name))
                    .children(glyph)
                    .children(bot.bot.clone().map(|id| {
                        let group = SharedString::from(format!("bot-row-{id}"));
                        let selector = format!("rm-bot-{id}");
                        hover_action(SharedString::from(selector.clone()), theme, "trash")
                            .debug_selector(move || selector)
                            .absolute()
                            .right(px(trash_right))
                            .bg(rgb(theme.hover))
                            .invisible()
                            .group_hover(group, |b| b.visible())
                            .tooltip(|window, cx| {
                                Tooltip::new(tr!("Remover bot", "Remove bot")).build(window, cx)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.ask_remove_bot(id.clone(), cx);
                            }))
                    }))
                    .when_some(bot.bot.as_ref(), |row, id| {
                        row.group(SharedString::from(format!("bot-row-{id}")))
                    })
                    .into_any_element();
                rows.push(tree_branch(theme, child, index == 0, false));
            }
            let new_bot = row("bot-new", theme, false)
                .debug_selector(|| "bot-new".into())
                .ml(px(TREE_END))
                .pl(px(7.))
                .text_color(rgb(theme.mut_))
                .on_click(cx.listener(|this, _, window, cx| this.open_new_bot(window, cx)))
                .child(icon("plus", 12., theme.mut_))
                .child(tr!("Novo bot", "New bot"))
                .into_any_element();
            rows.push(tree_branch(theme, new_bot, count == 0, true));
        }
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(2.))
            .children(rows)
            .into_any_element()
    }

    fn timeline_elements(&self, entries: Vec<Entry>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = self.theme;
        let shell = cx.weak_entity();
        let assistant = self.store.read(cx).assistant_thread_id.clone();
        let mut out = Vec::new();
        // Só a última fala de cada bot se mexe; as anteriores ficam paradas.
        let last: HashMap<String, u32> = entries
            .iter()
            .map(|e| (e.thread.clone(), e.number))
            .collect();
        for entry in entries {
            if !entry.to.is_empty() && !entry.prompt.trim().is_empty() {
                out.push(
                    bubble(theme)
                        .children(
                            entry
                                .to
                                .iter()
                                .filter(|name| !name.is_empty())
                                .map(|name| chip(theme).child(format!("@{name}"))),
                        )
                        .child(div().min_w_0().child(entry.prompt.clone()))
                        .into_any_element(),
                );
            }
            let key = format!("{}-{}", entry.thread, entry.number);
            let mut body: Vec<AnyElement> = Vec::new();
            for (index, item) in entry.items {
                body.push(match item {
                    Item::Text(text) => div()
                        .min_w_0()
                        .child(markdown_text_view(
                            SharedString::from(format!("hub-{key}-{index}")),
                            text.into(),
                            entry.running,
                            self.font_size,
                            theme,
                            Some(shell.clone()),
                        ))
                        .into_any_element(),
                    Item::User { text, .. } => bubble(theme).child(text).into_any_element(),
                    Item::Error(text) => div()
                        .text_color(rgb(theme.bad))
                        .child(text)
                        .into_any_element(),
                    Item::Notice(text) => div()
                        .text_color(rgb(theme.mut_))
                        .child(text)
                        .into_any_element(),
                    _ => continue,
                });
            }
            if entry.running {
                body.push(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_color(rgb(theme.mut_))
                        .child(spinner(
                            SharedString::from(format!("hub-spin-{key}")),
                            12.,
                            theme.info,
                        ))
                        .child(
                            div().min_w_0().truncate().child(
                                entry
                                    .tool
                                    .unwrap_or_else(|| tr!("Trabalhando", "Working").into()),
                            ),
                        )
                        .into_any_element(),
                );
            }
            if body.is_empty() {
                continue;
            }
            let thread = entry.thread.clone();
            out.push(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(if Some(&entry.thread) == assistant.as_ref() {
                        avatar(theme, &entry.name, 28.).into_any_element()
                    } else if last.get(&entry.thread) == Some(&entry.number) {
                        self.bot_pet("last", &entry.thread, 32., cx)
                    } else {
                        self.pet_still(&entry.thread, 32.)
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("hub-name-{key}")))
                                            .cursor_pointer()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(entry.name)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.open_thread_bot(&thread, cx)
                                            })),
                                    )
                                    .children(entry.project.map(|project| {
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(rgb(theme.mut_))
                                            .child(format!("#{project}"))
                                    })),
                            )
                            .children(body),
                    )
                    .into_any_element(),
            );
        }
        out
    }

    fn open_thread_bot(&mut self, thread: &str, cx: &mut Context<Self>) {
        // O Flux Bot já é o chat em que se está.
        if self.store.read(cx).assistant_thread_id.as_deref() != Some(thread) {
            self.open_bot_chat(Some(thread.to_owned()), cx);
        }
    }

    /// Um pedido de cada vez, acima do campo; some assim que é respondido.
    fn bots_approval(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        let store = self.store.read(cx);
        let waiting: Vec<_> = all_bots(store)
            .into_iter()
            .filter_map(|bot| Some((bot.thread?, bot.name)))
            .flat_map(|(thread, name)| {
                pending_permissions(store, &thread)
                    .into_iter()
                    .map(move |(request, title)| (thread.clone(), name.clone(), request, title))
            })
            .collect();
        let total = waiting.len();
        let (thread, name, request, title) = waiting.into_iter().next()?;
        let choice = |id: &'static str, kind, label: &'static str, decision: &'static str| {
            let (store, thread) = (self.store.clone(), thread.clone());
            components::button(id, theme, kind, label)
                .debug_selector(move || id.into())
                .on_click(move |_, _, cx| {
                    store.update(cx, |s, _| s.resolve(&thread, request, decision))
                })
        };
        let head = div()
            .flex()
            .items_center()
            .gap_2()
            .text_size(px(12.5))
            .font_weight(FontWeight::SEMIBOLD)
            .child(avatar(theme, &name, 20.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(trf!("{name} pede permissão", "{name} requests permission")),
            )
            .when(total > 1, |h| {
                h.child(
                    div()
                        .font_weight(FontWeight::NORMAL)
                        .text_color(rgb(theme.mut_))
                        .child(trf!("1 de {total}", "1 of {total}")),
                )
            });
        let body = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(12.))
            .child(div().font_family(MONO_FONT).text_size(px(12.)).child(title))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(6.))
                    .child(choice(
                        "bots-deny",
                        ButtonKind::Secondary,
                        tr!("Recusar", "Deny"),
                        "deny",
                    ))
                    .child(choice(
                        "bots-approve",
                        ButtonKind::Primary,
                        tr!("Aprovar", "Approve"),
                        "approve_once",
                    )),
            );
        let card = div().w_full().mb_2().child(tray(theme, head, body));
        Some(if self.reduced_motion || cx.reduce_motion() {
            card.into_any_element()
        } else {
            card.with_animation(
                SharedString::from(format!("bots-ask-{thread}-{request}")),
                motion::anim(motion::STAGE_MS),
                |el, delta| el.opacity(delta),
            )
            .into_any_element()
        })
    }

    /// Perguntas e credenciais se respondem na conversa do bot: um atalho até lá.
    fn bots_waiting(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = self.theme;
        let store = self.store.read(cx);
        let waiting: Vec<_> = all_bots(store)
            .into_iter()
            .filter_map(|bot| {
                let why = blocked_elsewhere(store, bot.thread.as_deref()?)?;
                Some((bot.bot, format!("{} {why}", bot.name)))
            })
            .collect();
        waiting
            .into_iter()
            .enumerate()
            .map(|(index, (bot, what))| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .mb_2()
                    .px_3()
                    .py_1()
                    .rounded(px(radius::LG))
                    .bg(rgb(theme.raise))
                    .child(dot(theme.warn))
                    .child(div().flex_1().min_w_0().truncate().child(what))
                    .child(
                        components::button(
                            ("bots-open", index),
                            theme,
                            ButtonKind::Secondary,
                            tr!("Abrir", "Open"),
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.open_bot_chat(bot.clone(), cx)),
                        ),
                    )
                    .into_any_element()
            })
            .collect()
    }

    /// Lista do `#` ou do modo de permissão, logo acima do campo.
    fn bots_popup(&self, menu: BotsMenu, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let store = self.store.read(cx);
        let option = |index: usize, label: String, on: bool| {
            let selector = format!("bots-option-{index}");
            row(("bots-option", index), theme, on)
                .debug_selector(move || selector)
                .child(div().flex_1().child(label))
                .when(on, |r| r.child(icon("check", 12., theme.fg)))
        };
        let (title, rows): (&str, Vec<AnyElement>) = match menu {
            BotsMenu::Project => {
                let choices = std::iter::once((None, tr!("Sem projeto", "No project").to_owned()))
                    .chain(
                        store
                            .projects
                            .iter()
                            .map(|p| (Some(p.id.clone()), p.name.clone())),
                    );
                let rows = choices
                    .enumerate()
                    .map(|(index, (id, name))| {
                        option(index, name, id == self.bots_project)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.pick_project(id.clone(), window, cx)
                            }))
                            .into_any_element()
                    })
                    .collect();
                (tr!("Projeto", "Project"), rows)
            }
            BotsMenu::Mode => {
                let threads: Vec<String> = all_bots(store)
                    .into_iter()
                    .filter_map(|bot| bot.thread)
                    .collect();
                let current = shared_mode(store);
                let rows = modes()
                    .iter()
                    .enumerate()
                    .map(|(index, (mode, label))| {
                        let (threads, mode) = (threads.clone(), *mode);
                        option(index, (*label).into(), current == Some(mode))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.store.update(cx, |store, cx| {
                                    for thread in &threads {
                                        store.set_mode(thread, mode, cx);
                                    }
                                });
                                this.bots_menu = None;
                                cx.notify();
                            }))
                            .into_any_element()
                    })
                    .collect();
                (
                    tr!("Permissão de todos os bots", "Permission for all bots"),
                    rows,
                )
            }
        };
        div()
            .id("bots-menu")
            .debug_selector(|| "bots-menu".into())
            .flex()
            .flex_col()
            .w(px(280.))
            .max_h(px(260.))
            .overflow_y_scroll()
            .mb_2()
            .p(px(6.))
            .rounded(px(radius::LG))
            .border_1()
            .border_color(rgb(theme.line))
            .bg(rgb(theme.pane))
            .shadow_lg()
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_size(px(11.))
                    .text_color(rgb(theme.mut_))
                    .child(title),
            )
            .children(rows)
            .into_any_element()
    }

    /// Seletor de provedor, modelo e esforço de quem vai receber o pedido.
    fn bots_model(
        &self,
        thread: Option<String>,
        cx: &mut Context<Self>,
    ) -> (Option<AnyElement>, Option<AnyElement>) {
        let theme = self.theme;
        let store = self.store.read(cx);
        let Some(id) = thread else {
            return (None, None);
        };
        let found = store
            .threads
            .iter()
            .chain(store.bot_threads.iter())
            .find(|t| t.id == id);
        let (Some(thread), Some(chat)) = (found.cloned(), store.chats.get(&id).cloned()) else {
            return (None, None);
        };
        let providers = store.providers.clone();
        let orchestrators = store.orchestrators.clone();
        let active = store.thread_orchestrators.get(&id).cloned();
        let model_cache = store.model_cache.clone();
        let button = model_button(
            &chat,
            &thread,
            active
                .as_deref()
                .and_then(|oid| orchestrators.iter().find(|o| o.id == oid)),
            &self.store,
            self.open_config.as_ref(),
            MODEL_POPOVER,
            theme,
            cx,
        )
        .debug_selector(|| "bots-model".into())
        .into_any_element();
        let menu = self
            .open_config
            .as_ref()
            .is_some_and(|(t, kind)| *t == id && kind == MODEL_POPOVER)
            .then(|| {
                thread_model_popover(
                    &chat,
                    &thread,
                    &providers,
                    &orchestrators,
                    active.as_deref(),
                    &model_cache,
                    self.browse_provider.as_deref(),
                    self.browse_orchestrator.as_deref(),
                    self.config_anim,
                    &self.model_search,
                    &self.store,
                    theme,
                    cx,
                )
            });
        (Some(button), menu)
    }

    fn bots_composer(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let store = self.store.read(cx);
        let names: Vec<_> = all_bots(store)
            .into_iter()
            .map(|b| (b.bot, b.name))
            .collect();
        let project = store
            .projects
            .iter()
            .find(|p| Some(&p.id) == self.bots_project.as_ref())
            .map_or_else(
                || tr!("# Projeto", "# Project").to_owned(),
                |p| format!("# {}", p.name),
            );
        let mode =
            shared_mode(store).map_or(tr!("Permissões mistas", "Mixed permissions"), |mode| {
                modes().iter().find(|(id, _)| *id == mode).map_or(
                    tr!("Permissões mistas", "Mixed permissions"),
                    |(_, label)| *label,
                )
            });
        let open_menu = |menu: BotsMenu| {
            cx.listener(move |this: &mut Shell, _: &ClickEvent, _, cx| {
                this.bots_menu = (this.bots_menu != Some(menu)).then_some(menu);
                cx.notify();
            })
        };
        let project = chip(theme)
            .id("bots-project")
            .debug_selector(|| "bots-project".into())
            .cursor_pointer()
            .child(project)
            .on_click(open_menu(BotsMenu::Project));
        let mode = chip(theme)
            .id("bots-mode")
            .debug_selector(|| "bots-mode".into())
            .cursor_pointer()
            .child(mode)
            .on_click(open_menu(BotsMenu::Mode));

        // `@` ainda incompleto: os nomes que combinam ficam a um clique.
        let text = self.bots_task.read(cx).value().to_string();
        let (targets, rest) = mentioned(&text, &names);
        // O modelo é o de quem vai receber: o primeiro citado, ou o Flux Bot.
        let target = targets
            .into_iter()
            .next()
            .flatten()
            .or_else(|| self.store.read(cx).assistant_thread_id.clone());
        let (model, model_menu) = self.bots_model(target, cx);
        let suggestions = rest.strip_prefix('@').map(|typed| {
            let typed = typed.to_lowercase();
            let done = text.trim_end().strip_suffix(&rest).unwrap_or("").to_owned();
            div().flex().flex_wrap().gap(px(6.)).mb_2().children(
                names
                    .iter()
                    .filter(|(_, name)| name.to_lowercase().starts_with(&typed))
                    .take(8)
                    .enumerate()
                    .map(|(index, (_, name))| {
                        let value = format!("{done}@{name} ");
                        chip(theme)
                            .id(("bots-suggestion", index))
                            .cursor_pointer()
                            .child(format!("@{name}"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let value = value.clone();
                                this.bots_task.update(cx, |input, cx| {
                                    input.set_value(value, window, cx);
                                    input.focus(window, cx);
                                });
                                cx.notify();
                            }))
                    }),
            )
        });

        div()
            .relative()
            .children(model_menu)
            .children(self.bots_menu.map(|menu| self.bots_popup(menu, cx)))
            .children(suggestions)
            .child(
                div()
                    .debug_selector(|| "bots-composer".into())
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p(px(10.))
                    .rounded(px(radius::XL))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .bg(rgb(theme.raise))
                    .shadow(crate::theme::lift())
                    .child(Input::new(&self.bots_task).appearance(false))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            // Alinhado ao texto do campo, que tem recuo próprio.
                            .pl(px(10.))
                            .child(project)
                            .child(mode)
                            .child(div().flex_1())
                            .children(model)
                            .child(
                                div()
                                    .id("bots-send")
                                    .debug_selector(|| "bots-send".into())
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .justify_center()
                                    .size(px(size::CONTROL))
                                    .rounded_full()
                                    .bg(rgb(theme.fg))
                                    .cursor_pointer()
                                    .hover(|b| b.opacity(0.85))
                                    .child(icon("up", 14., theme.pane))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.send_to_bots(window, cx)
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// Todos num chat só; escolher um bot mostra a conversa completa dele.
    pub(super) fn bots_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        if self.bot_chat_open {
            return div()
                .debug_selector(|| "bot-chat".into())
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(self.assistant_view(cx))
                .into_any_element();
        }

        let store = self.store.read(cx);
        let show_older = self.show_older.contains(ALL_OLDER);
        let entries = timeline(store, show_older);
        let hidden: usize = all_bots(store)
            .into_iter()
            .filter_map(|bot| store.chats.get(&bot.thread?))
            .map(|chat| {
                chat.turns
                    .iter()
                    .filter(|turn| turn.number < chat.context_from)
                    .count()
            })
            .sum();
        let version: u64 = all_bots(store)
            .into_iter()
            .filter_map(|bot| store.chats.get(&bot.thread?))
            .map(|chat| chat.version)
            .sum();
        let can_start = store.connected
            && !store.workspaces.is_empty()
            && !store
                .threads
                .iter()
                .any(|t| Some(&t.id) == store.assistant_thread_id.as_ref());
        if self.bots_version != version {
            self.bots_version = version;
            self.bots_scroll.scroll_to_bottom();
        }
        let mut messages = self.timeline_elements(entries, cx);
        let older = (hidden > 0).then(|| {
            older_link(show_older, hidden)
                .on_click(cx.listener(|this, _, _, cx| {
                    if !this.show_older.remove(ALL_OLDER) {
                        this.show_older.insert(ALL_OLDER.into());
                    }
                    cx.notify();
                }))
                .text_color(rgb(theme.mut_))
                .hover(|d| d.text_color(rgb(theme.fg)))
        });
        if messages.is_empty() {
            messages.push(
                div()
                    .text_center()
                    .text_color(rgb(theme.mut_))
                    .child(tr!(
                        "Peça algo abaixo. Use # para o projeto e @ para chamar um bot.",
                        "Ask something below. Use # for the project and @ to call a bot."
                    ))
                    .into_any_element(),
            );
        }
        let start = can_start.then(|| {
            components::button(
                "bots-start",
                theme,
                ButtonKind::Secondary,
                tr!(
                    "Iniciar conversa com o Flux Bot",
                    "Start a chat with Flux Bot"
                ),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.store
                    .update(cx, |store, cx| store.start_assistant_thread(cx));
            }))
        });
        let popovers = self.assistant_popovers(cx);
        let approval = self.bots_approval(cx);
        let waiting = self.bots_waiting(cx);
        let column = || div().w_full().max_w(px(720.)).mx_auto().px_5();
        div()
            .debug_selector(|| "bots-all".into())
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .children(older)
            .child(
                div()
                    .id("bots-log")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.bots_scroll)
                    .child(
                        column()
                            // Conversa curta fica junto do campo.
                            .mt_auto()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .gap(px(18.))
                            .pt_5()
                            .pb_2()
                            .children(messages)
                            .children(start.map(|b| div().flex().justify_center().child(b))),
                    ),
            )
            .child(
                column()
                    .flex_none()
                    .pb_3()
                    .children(waiting)
                    .children(approval)
                    .child(self.bots_composer(cx)),
            )
            // Por último, para ficar por cima das mensagens.
            .children(popovers)
            .into_any_element()
    }
}

/// Modo comum a todos os bots; `None` quando diferem.
fn shared_mode(store: &Store) -> Option<&'static str> {
    let mut found = None;
    for bot in all_bots(store) {
        let Some(thread) = bot
            .thread
            .and_then(|id| store.threads.iter().find(|t| t.id == id))
        else {
            continue;
        };
        let mode = modes().iter().find(|(id, _)| *id == thread.mode)?.0;
        if found.replace(mode).is_some_and(|other| other != mode) {
            return None;
        }
    }
    found.or(Some("ask"))
}

#[cfg(test)]
mod tests {
    use super::mentioned;

    #[test]
    fn mentions_pick_the_longest_names_and_keep_the_task() {
        let names = vec![
            (None, "Flux Bot".to_owned()),
            (Some("a".to_owned()), "QA".to_owned()),
            (Some("b".to_owned()), "QA do site".to_owned()),
        ];
        let (bots, task) = mentioned("@qa do site @QA teste o login", &names);
        assert_eq!(bots, [Some("b".to_owned()), Some("a".to_owned())]);
        assert_eq!(task, "teste o login");
        assert_eq!(mentioned("@ninguém faça", &names).1, "@ninguém faça");
        assert!(mentioned("@QAx faça", &names).0.is_empty());
        assert!(mentioned("sem citação", &names).0.is_empty());
    }
}
