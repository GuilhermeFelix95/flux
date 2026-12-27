//! Conversa com um agente: o fio de turnos e o campo de mensagem.

use flux_protocol::{AgentState, Thread};
use gpui_kit::component::{
    input::{Input, InputState},
    text::TextView,
};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    components::{icon, icon_button},
    shell::Shell,
    state::{Chat, Item, Store, Turn},
    theme::{MONO_FONT, MONO_SIZE, Theme},
};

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

pub fn chat(
    chat: &Chat,
    thread: &Thread,
    composer: &Composer,
    store: &Entity<Store>,
    open_turn: Option<&(String, u32)>,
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
            turn_row(turn, thread, store, open, at == last, busy, theme, cx)
        })
        .collect();

    div()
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
                .px_4()
                .pt_2()
                .children(turns),
        )
        .child(composer_bar(thread, composer, store, busy, theme, cx))
}

fn composer_bar(
    thread: &Thread,
    composer: &Composer,
    store: &Entity<Store>,
    busy: bool,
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
    let autonomous = thread.mode == "autonomous";
    let (id, mode_store) = (thread.id.clone(), store.clone());
    let mode = icon_button(
        SharedString::from(format!("mode-{}", thread.id)),
        theme,
        "shield",
        tip,
    )
    .on_click(move |_, _, cx| mode_store.update(cx, |s, cx| s.set_mode(&id, next, cx)))
    .when(thread.mode != "ask", |button| {
        button.border_1().border_color(rgb(color))
    });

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
        .flex_none()
        .items_center()
        .gap_1()
        .mx_2()
        .mb_2()
        .p(px(5.))
        .rounded(px(10.))
        .bg(rgb(theme.raise))
        .border_1()
        .border_color(rgb(if autonomous { theme.warn } else { theme.raise }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(Input::new(&composer.input).appearance(false)),
        )
        .child(mode)
        .child(action)
}

#[allow(clippy::too_many_arguments)]
fn turn_row(
    turn: &Turn,
    thread: &Thread,
    store: &Entity<Store>,
    open: bool,
    last: bool,
    busy: bool,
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
        .map(|(at, item)| item_view(item, at, turn, thread, store, theme))
        .collect();
    let diff = turn.diff.as_deref().map(|patch| diff_view(patch, theme));

    div()
        .flex()
        .gap_2()
        .child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .items_center()
                .child(node)
                .when(!last, |rail| {
                    rail.child(div().flex_1().w(px(1.)).bg(rgb(theme.line)))
                }),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap_2()
                .pb_4()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(turn.prompt.clone()),
                )
                .children(actions)
                .children(items)
                .children(diff),
        )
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

fn item_view(
    item: &Item,
    at: usize,
    turn: &Turn,
    thread: &Thread,
    store: &Entity<Store>,
    theme: Theme,
) -> AnyElement {
    let key = format!("{}-{}-{at}", thread.id, turn.number);
    match item {
        Item::Text(text) => TextView::markdown(SharedString::from(key), text.clone())
            .selectable(true)
            .into_any_element(),
        Item::Thought(text) => div()
            .text_color(rgb(theme.mut_))
            .child(text.clone())
            .into_any_element(),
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
