//! Conversa com um agente: o fio de turnos e o campo de mensagem.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use flux_protocol::{AgentState, ConfigOption, Provider, Thread};
use gpui_kit::component::{
    input::{Input, InputState},
    text::TextView,
    tooltip::Tooltip,
};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    components::{icon, icon_button, icon_button_colored, row},
    shell::Shell,
    state::{Chat, Item, Store, Turn},
    theme::{MONO_FONT, MONO_SIZE, Theme},
};

/// Chave do popover unificado de provedor + modelo.
const MODEL_POPOVER: &str = "__model__";

pub fn provider_label(id: &str) -> String {
    match id {
        "claude" => "Claude Code".into(),
        "codex" => "Codex".into(),
        "opencode" => "OpenCode".into(),
        "gemini" => "Gemini".into(),
        other => other.to_owned(),
    }
}

pub fn provider_icon(id: &str) -> &'static str {
    match id {
        "claude" => "claude",
        "codex" => "codex",
        "opencode" => "opencode",
        "gemini" => "gemini",
        _ => "agent",
    }
}

/// Linhas de um diff desenhadas dentro da conversa.
const MAX_DIFF_LINES: usize = 300;

pub struct Composer {
    pub input: Entity<InputState>,
    scroll: ScrollHandle,
    seen: u64,
    _sent: Subscription,
}

impl Composer {
    pub fn new(input: Entity<InputState>, sent: Subscription) -> Self {
        Self {
            input,
            scroll: ScrollHandle::new(),
            seen: 0,
            _sent: sent,
        }
    }

    /// Acompanha o texto novo, a menos que o usuário tenha rolado para cima.
    pub fn follow(&mut self, version: u64) {
        if self.seen == version {
            return;
        }
        let at_end = self.scroll.offset().y <= px(40.) - self.scroll.max_offset().y;
        if self.seen == 0 || at_end {
            self.scroll.scroll_to_bottom();
        }
        self.seen = version;
    }
}

#[allow(clippy::too_many_arguments)]
pub fn chat(
    chat: &Chat,
    thread: &Thread,
    providers: &[Provider],
    model_cache: &HashMap<String, Vec<ConfigOption>>,
    composer: &Composer,
    store: &Entity<Store>,
    open_turn: Option<&(String, u32)>,
    open_config: Option<&(String, String)>,
    browse_provider: Option<&str>,
    config_anim: u64,
    model_search: &Entity<InputState>,
    open_thoughts: &HashSet<String>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Div {
    let busy = matches!(
        thread.state,
        AgentState::Working | AgentState::WaitingApproval
    );
    let last = chat.turns.len().saturating_sub(1);
    let turns: Vec<_> = chat
        .turns
        .iter()
        .enumerate()
        .map(|(at, turn)| {
            let open = open_turn.is_some_and(|(id, n)| *id == thread.id && *n == turn.number);
            turn_row(
                turn,
                thread,
                store,
                open,
                at == last,
                busy,
                open_thoughts,
                theme,
                cx,
            )
        })
        .collect();

    let popover = open_config
        .filter(|(id, _)| *id == thread.id)
        .map(|(_, _)| {
            let viewing = browse_provider.unwrap_or(&thread.provider_id);
            let options: &[ConfigOption] =
                if viewing == thread.provider_id && !chat.config_options.is_empty() {
                    &chat.config_options
                } else {
                    model_cache.get(viewing).map_or(&[], Vec::as_slice)
                };
            let model_opt = options.iter().find(|o| o.category == "model");
            let effort_opt = options.iter().find(|o| o.category == "thought_level");
            model_popover(
                thread,
                viewing,
                providers,
                model_opt,
                effort_opt,
                busy,
                config_anim,
                model_search,
                store,
                theme,
                cx,
            )
        });

    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(
            div()
                .id(SharedString::from(format!("chat-{}", thread.id)))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&composer.scroll)
                .px_5()
                .py_4()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .w_full()
                        .max_w(px(780.))
                        .mx_auto()
                        .children(turns),
                ),
        )
        .child(composer_bar(
            chat,
            thread,
            composer,
            store,
            busy,
            open_config,
            theme,
            cx,
        ))
        .children(popover)
}

#[allow(clippy::too_many_arguments)]
fn composer_bar(
    chat: &Chat,
    thread: &Thread,
    composer: &Composer,
    store: &Entity<Store>,
    busy: bool,
    open_config: Option<&(String, String)>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Div {
    let (next, tip, color) = match thread.mode.as_str() {
        "auto_edit" => (
            "autonomous",
            "Permissão: auto-editar, edições passam sozinhas",
            theme.acc,
        ),
        "autonomous" => (
            "ask",
            "Permissão: autônomo, nada pede aprovação",
            theme.warn,
        ),
        _ => ("auto_edit", "Permissão: perguntar", theme.mut_),
    };
    let (id, mode_store) = (thread.id.clone(), store.clone());
    let mode = icon_button_colored(
        SharedString::from(format!("mode-{}", thread.id)),
        theme,
        "shield",
        color,
        tip,
    )
    .on_click(move |_, _, cx| mode_store.update(cx, |s, cx| s.set_mode(&id, next, cx)));

    // Botão único e limpo de provedor + modelo + effort (abre o seletor em 2 colunas).
    let model_opt = chat.config_options.iter().find(|o| o.category == "model");
    let effort_opt = chat
        .config_options
        .iter()
        .find(|o| o.category == "thought_level");
    let provider_name = provider_label(&thread.provider_id);
    let model_name = model_opt.and_then(|opt| {
        opt.options
            .iter()
            .find(|c| c.value == opt.current)
            .map(|c| c.name.clone())
            .or_else(|| Some(opt.current.clone()))
    });
    let effort_name = effort_opt.and_then(|opt| {
        opt.options
            .iter()
            .find(|c| c.value == opt.current)
            .map(|c| c.name.clone())
            .or_else(|| Some(opt.current.clone()))
    });
    let summary = match (&model_name, &effort_name) {
        (Some(model), Some(effort)) => format!("{provider_name}  ·  {model}  ·  {effort}"),
        (Some(model), None) => format!("{provider_name}  ·  {model}"),
        (None, _) => provider_name.clone(),
    };
    let model_tip: SharedString = summary.clone().into();
    let model_active = open_config.is_some_and(|(t, _)| *t == thread.id);
    let model_key = (thread.id.clone(), MODEL_POPOVER.to_owned());
    let current_provider = thread.provider_id.clone();
    let model_btn = div()
        .id(SharedString::from(format!("cfg-model-{}", thread.id)))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(26.))
        .max_w(px(360.))
        .px(px(8.))
        .rounded(px(6.))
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
                this.browse_provider = Some(current_provider.clone());
                this.config_anim += 1;
                this.model_search.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.focus(window, cx);
                });
            }
            cx.notify();
        }))
        .child(icon(provider_icon(&thread.provider_id), 13., theme.mut_))
        .child(
            div()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(summary),
        );

    let id = thread.id.clone();
    let action = if busy {
        let stop_store = store.clone();
        icon_button(
            SharedString::from(format!("stop-{}", thread.id)),
            theme,
            "stop",
            "Parar",
        )
        .on_click(move |_, _, cx| stop_store.update(cx, |s, _| s.cancel(&id)))
    } else {
        icon_button(
            SharedString::from(format!("send-{}", thread.id)),
            theme,
            "up",
            "Enviar  Enter",
        )
        .on_click(cx.listener(move |this, _, window, cx| this.send(&id, window, cx)))
    };

    div()
        .flex()
        .flex_col()
        .flex_none()
        .gap(px(4.))
        .mx_2()
        .mb_2()
        .p(px(6.))
        .rounded(px(10.))
        .bg(rgb(theme.raise))
        .border_1()
        .border_color(rgb(theme.line))
        .child(
            div()
                .w_full()
                .min_w_0()
                .child(Input::new(&composer.input).appearance(false)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(model_btn)
                .child(div().flex_1())
                .child(mode)
                .child(action),
        )
}

/// Seletor em 2 colunas com tamanho fixo e animação fluida:
/// esquerda navega entre as CLIs (0ms, sem reiniciar a sessão); direita busca/escolhe modelo + effort.
#[allow(clippy::too_many_arguments)]
fn model_popover(
    thread: &Thread,
    viewing: &str,
    providers: &[Provider],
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
    let provider_rows: Vec<_> = providers
        .iter()
        .filter(|p| p.available)
        .map(|p| {
            let browsing = p.id == viewing;
            let active = p.id == thread.provider_id;
            let tid = thread.id.clone();
            let pid = p.id.clone();
            row(
                SharedString::from(format!("prov-{tid}-{pid}")),
                theme,
                browsing,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.browse_provider = Some(pid.clone());
                this.model_search.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.focus(window, cx);
                });
                cx.notify();
            }))
            .child(icon(
                provider_icon(&p.id),
                13.,
                if active { theme.acc } else { theme.mut_ },
            ))
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(provider_label(&p.id)),
            )
            .when(active, |r| {
                r.child(div().size(px(5.)).rounded_full().bg(rgb(theme.acc)))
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
                        if is_active_provider {
                            target.update(cx, |s, cx| s.set_config(&tid, &cid, &val, cx));
                        } else {
                            target.update(cx, |s, cx| {
                                s.set_provider(&tid, &pid, Some((&cid, &val)), cx)
                            });
                        }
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
                            .rounded(px(6.))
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
                .child("Padrão do modelo"),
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

    let empty_msg = if total_models == 0 {
        Some("Carregando modelos…")
    } else if model_rows.is_empty() {
        Some("Nenhum modelo encontrado")
    } else {
        None
    };
    let anim_id = SharedString::from(format!("anim-pop-{}-{config_anim}", thread.id));

    div()
        .id(SharedString::from(format!("cfg-pop-model-{}", thread.id)))
        .occlude()
        .absolute()
        .left(px(10.))
        .bottom(px(80.))
        .w(px(468.))
        .h(px(336.))
        .rounded(px(12.))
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
                        .w(px(152.))
                        .h_full()
                        .p(px(8.))
                        .gap(px(2.))
                        .border_r_1()
                        .border_color(rgb(theme.line))
                        .child(
                            div()
                                .px_2()
                                .pb_1()
                                .text_size(px(11.))
                                .text_color(rgb(theme.mut_))
                                .child("Agente"),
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
                .child(
                    // Coluna 2 fixa: Busca + Modelos (scroll interno) + Effort (altura fixa)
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
                                .rounded(px(7.))
                                .bg(rgb(theme.raise))
                                .border_1()
                                .border_color(rgb(theme.line))
                                .child(Input::new(model_search).appearance(false)),
                        )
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
                        .child(effort_section),
                ),
        )
        .with_animation(
            anim_id,
            Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint()),
            |el, delta| {
                el.opacity(delta)
                    .bottom(px(62. + 18. * delta))
                    .h(px(312. + 24. * delta))
            },
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn turn_row(
    turn: &Turn,
    thread: &Thread,
    store: &Entity<Store>,
    open: bool,
    last: bool,
    busy: bool,
    open_thoughts: &HashSet<String>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Div {
    let waiting = turn.running
        && turn
            .items
            .iter()
            .any(|i| matches!(i, Item::Permission { allowed: None, .. }));
    let color = match (waiting, open || turn.running) {
        (true, _) => theme.warn,
        (false, true) => theme.acc,
        _ => theme.mut_,
    };
    let key = (thread.id.clone(), turn.number);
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
        .child(
            div()
                .size(px(9.))
                .rounded_full()
                .border_1()
                .border_color(rgb(color))
                .when(waiting || open || turn.running, |dot| dot.bg(rgb(color))),
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.open_turn = (this.open_turn.as_ref() != Some(&key)).then(|| key.clone());
            cx.notify();
        }));

    let actions = open.then(|| actions(turn, thread, store, busy, theme, cx));
    let items: Vec<AnyElement> = turn
        .items
        .iter()
        .enumerate()
        .map(|(at, item)| item_view(item, at, turn, thread, store, open_thoughts, theme, cx))
        .collect();
    let diff = turn.diff.as_deref().map(|patch| diff_view(patch, theme));

    let has_agent = actions.is_some() || !items.is_empty() || diff.is_some();

    div()
        .flex()
        .flex_col()
        .w_full()
        .gap_3()
        .when(!last, |turn| turn.pb_6())
        .when(last, |turn| turn.pb_4())
        // Mensagem do usuário à direita, em bolha tonal neutra.
        .child(
            div().flex().justify_end().w_full().child(
                div()
                    .max_w(px(540.))
                    .px(px(14.))
                    .py(px(9.))
                    .rounded(px(14.))
                    .bg(rgb(theme.raise))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .child(turn.prompt.clone()),
            ),
        )
        // Resposta do agente à esquerda, ancorada no nó do fio de turnos.
        .when(has_agent || turn.running, |turn_box| {
            turn_box.child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(div().pt(px(2.)).child(node))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .children(actions)
                            .children(items)
                            .children(diff),
                    ),
            )
        })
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
            .child("Turno sem checkpoint");
    };
    let number = turn.number;
    let (id, diff_store) = (thread.id.clone(), store.clone());
    let diff = icon_button(
        SharedString::from(format!("diff-{}-{number}", thread.id)),
        theme,
        "diff",
        "Ver alterações",
    )
    .on_click(move |_, _, cx| diff_store.update(cx, |s, cx| s.toggle_diff(&id, number, after, cx)));
    let (id, revert_store) = (thread.id.clone(), store.clone());
    let revert = icon_button(
        SharedString::from(format!("revert-{}-{number}", thread.id)),
        theme,
        "undo",
        "Voltar para antes deste turno",
    )
    .on_click(cx.listener(move |_, _, window, cx| {
        let answer = window.prompt(
            PromptLevel::Warning,
            "Voltar para antes deste turno?",
            Some(
                "Os arquivos voltam ao estado anterior. Um checkpoint de segurança é criado antes.",
            ),
            &["Voltar", "Cancelar"],
            cx,
        );
        let (id, store) = (id.clone(), revert_store.clone());
        cx.spawn(async move |_, cx| {
            if answer.await == Ok(0) {
                store.update(cx, |s, _| s.revert(&id, before));
            }
        })
        .detach();
    }));
    row.child(diff).when(!busy, |row| row.child(revert))
}

#[allow(clippy::too_many_arguments)]
fn item_view(
    item: &Item,
    at: usize,
    turn: &Turn,
    thread: &Thread,
    store: &Entity<Store>,
    open_thoughts: &HashSet<String>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let key = format!("{}-{}-{at}", thread.id, turn.number);
    match item {
        Item::Text(text) => TextView::markdown(SharedString::from(key), text.clone())
            .selectable(true)
            .into_any_element(),
        Item::Thought(text) => {
            let expanded = open_thoughts.contains(&key);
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
                            if !this.open_thoughts.remove(&toggle_key) {
                                this.open_thoughts.insert(toggle_key.clone());
                            }
                            cx.notify();
                        }))
                        .child(if expanded {
                            "▾ Raciocínio"
                        } else {
                            "▸ Raciocínio"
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
                .when(expanded, |box_| {
                    box_.child(
                        div()
                            .pl_3()
                            .border_l_2()
                            .border_color(rgb(theme.line))
                            .text_size(px(12.))
                            .text_color(rgb(theme.mut_))
                            .child(text.clone()),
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
            let button = |name: &'static str, tip, decision: &'static str| {
                let (id, store) = (thread.id.clone(), store.clone());
                icon_button(
                    SharedString::from(format!("{decision}-{key}")),
                    theme,
                    name,
                    tip,
                )
                .on_click(move |_, _, cx| {
                    store.update(cx, |s, _| s.resolve(&id, request, decision))
                })
            };
            card.pl_3()
                .pr(px(6.))
                .py(px(5.))
                .rounded(px(9.))
                .border_1()
                .border_color(rgb(theme.warn))
                .child(command)
                .child(button("check", "Aprovar uma vez", "approve_once"))
                .child(button("checks", "Aprovar na sessão", "approve_session"))
                .child(button("x", "Recusar", "deny"))
                .into_any_element()
        }
        Item::Error(message) => div()
            .text_color(rgb(theme.bad))
            .child(message.clone())
            .into_any_element(),
    }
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
        .when(patch.is_empty(), |view| view.child("Nenhum arquivo mudou."))
        .when(hidden > 0, |view| {
            view.child(format!("… mais {hidden} linhas"))
        })
}
