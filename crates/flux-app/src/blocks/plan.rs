//! As etapas do pedido: num painel flutuante no canto enquanto o agente
//! trabalha e, ao terminar, recolhidas na conversa como registro.

use std::time::{Duration, Instant};

use flux_protocol::{tr, trf};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    components, motion,
    state::{Chat, Item, Step, Store, Turn},
    theme::Theme,
};

/// Abaixo disto não há largura para abrir o painel ao lado da conversa.
const ROOM: f32 = 640.;
const FLOAT_WIDTH: f32 = 240.;
const PILL_WIDTH: f32 = 104.;
const MARGIN: f32 = 14.;
/// Lado direito que o painel aberto ocupa.
const SHIFT: f32 = FLOAT_WIDTH + MARGIN + 10.;
/// Largura do texto da conversa, centrada no espaço que sobra.
const COLUMN: f32 = 680.;
/// Entrar, abrir e recolher.
const MOVE: Duration = Duration::from_millis(motion::DURATION_MS);
/// O painel terminado fica à vista um instante e então sai.
const LEAVE: Duration = Duration::from_millis(1600);

/// Onde o painel está neste instante da animação.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    /// 0 fora da tela, 1 no lugar.
    presence: f32,
    /// 0 pílula, 1 aberto.
    open: f32,
    /// Início do movimento em curso, para pedir os próximos quadros.
    moving: Option<(Instant, Duration)>,
}

/// Acelera e freia por igual.
fn ease(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    if t < 0.5 {
        4. * t * t * t
    } else {
        1. - (2. - 2. * t).powi(3) / 2.
    }
}

/// Quanto a conversa precisa andar para o painel não cobrir o texto: nada quando
/// a margem ao lado da coluna já o comporta.
fn room_needed(width: f32) -> f32 {
    if width == 0. {
        return 0.;
    }
    (2. * SHIFT + COLUMN - width).clamp(0., SHIFT)
}

fn pose(chat: &Chat, wide: bool, reduced: bool, now: Instant) -> Option<(&Turn, Pose)> {
    let turn = chat.turns.last().filter(|turn| !turn.plan.is_empty())?;
    let mut moving = None;
    let mut done = |at: Instant| {
        let elapsed = now.saturating_duration_since(at);
        if reduced || elapsed >= MOVE {
            1.
        } else {
            moving = Some((at, MOVE));
            ease(elapsed.as_secs_f32() / MOVE.as_secs_f32())
        }
    };
    if !turn.running {
        let (number, at, collapsed) = chat.steps_left?;
        let elapsed = now.saturating_duration_since(at);
        if number != turn.number || elapsed >= LEAVE {
            return None;
        }
        // Parado nos primeiros 60%, depois sai devolvendo o espaço à conversa.
        let t = elapsed.as_secs_f32() / LEAVE.as_secs_f32();
        let presence = if reduced {
            1.
        } else {
            1. - ease((t - 0.6) / 0.4)
        };
        let open = if wide != collapsed { 1. } else { 0. };
        return Some((
            turn,
            Pose {
                presence,
                open,
                moving: Some((at, LEAVE)),
            },
        ));
    }
    let presence = chat.steps_shown.map_or(1., &mut done);
    let toggled = chat.steps_toggled.map_or(1., &mut done);
    let open = if wide != turn.steps_flipped {
        toggled
    } else {
        1. - toggled
    };
    Some((
        turn,
        Pose {
            presence,
            open,
            moving,
        },
    ))
}

/// Etapa que o turno está fazendo: posição a partir de 1 e o total.
pub(crate) fn progress(chat: &Chat) -> Option<(usize, usize)> {
    let steps = &chat.running_turn()?.plan;
    let done = steps.iter().filter(|s| s.status == "completed").count();
    Some((done, steps.len()))
}

fn waiting(turn: &Turn) -> bool {
    turn.items
        .iter()
        .any(|item| matches!(item, Item::Permission { allowed: None, .. }))
}

fn headline(turn: &Turn) -> &'static str {
    let complete = turn.plan.iter().all(|s| s.status == "completed");
    if turn.running {
        if waiting(turn) {
            tr!("Esperando você", "Waiting for you")
        } else {
            tr!("Em andamento", "In progress")
        }
    } else if complete {
        tr!("Concluído", "Done")
    } else if turn.items.iter().any(|i| matches!(i, Item::Error(_))) {
        tr!("Parou com erro", "Stopped with an error")
    } else {
        tr!("Incompleto", "Incomplete")
    }
}

fn row(theme: Theme, turn: &Turn, index: usize, step: &Step) -> Div {
    let running = turn.running && step.status == "in_progress";
    let mark = match step.status.as_str() {
        "completed" => components::icon("check", 11., theme.ok).into_any_element(),
        "in_progress" if running => components::spinner(
            SharedString::from(format!("step-spin-{}-{index}", turn.number)),
            11.,
            theme.info,
        ),
        _ => components::dot(theme.line).into_any_element(),
    };
    div()
        .flex()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .flex_none()
                .justify_center()
                .items_center()
                .w(px(12.))
                .h(px(18.))
                .child(mark),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(rgb(if running { theme.fg } else { theme.mut_ }))
                .child(step.content.clone()),
        )
}

pub(crate) struct Float {
    pub element: AnyElement,
    /// Espaço que a conversa cede à direita neste quadro.
    pub shift: Pixels,
    pub moving: bool,
}

/// O painel do canto: entra deslizando, empurra a conversa e, ao fim, sai.
/// `width` é a largura da conversa; zero enquanto ainda não foi medida.
/// `docked`: o cartão de alterações está aberto e o painel vai logo abaixo dele.
pub(crate) fn steps_float(
    chat: &Chat,
    thread_id: &str,
    width: Pixels,
    docked: bool,
    reduced: bool,
    store: &Entity<Store>,
    theme: Theme,
) -> Option<Float> {
    let wide = docked || width == px(0.) || width >= px(ROOM);
    let (turn, pose) = pose(chat, wide, reduced, Instant::now())?;
    let card = steps_card(turn, thread_id, pose.open, true, store, theme)?;
    let leaving = !turn.running;
    // Quem redesenha a cada quadro é este relógio vazio; a posição sai de `pose`.
    let clock = pose.moving.map(|(at, length)| {
        div().with_animation(
            SharedString::from(format!("steps-clock-{thread_id}-{at:?}")),
            Animation::new(length),
            |clock, _| clock,
        )
    });
    let element = div()
        .debug_selector(move || {
            if leaving {
                "steps-leaving".to_owned()
            } else {
                "steps-float".to_owned()
            }
        })
        .map(|frame| {
            let slide = 60. * (1. - pose.presence);
            if docked {
                frame.relative().left(px(slide))
            } else {
                frame.absolute().top(px(10.)).right(px(MARGIN - slide))
            }
        })
        .w(px(PILL_WIDTH + (FLOAT_WIDTH - PILL_WIDTH) * pose.open))
        .opacity(pose.presence)
        .when(!leaving, |frame| frame.occlude())
        .child(card)
        .children(clock)
        .into_any_element();
    let shift = if wide && !docked {
        px(room_needed(f32::from(width)) * pose.presence * pose.open)
    } else {
        px(0.)
    };
    Some(Float {
        element,
        shift,
        moving: pose.moving.is_some() && !leaving,
    })
}

/// `open` vai de 0 (recolhido) a 1 (aberto); o clique inverte o padrão do turno.
pub(crate) fn steps_card(
    turn: &Turn,
    thread_id: &str,
    open: f32,
    floating: bool,
    store: &Entity<Store>,
    theme: Theme,
) -> Option<AnyElement> {
    let total = turn.plan.len();
    if total == 0 {
        return None;
    }
    let done = turn.plan.iter().filter(|s| s.status == "completed").count();
    // Altura aproximada da lista, só para recortar enquanto abre e fecha.
    let rows: usize = turn
        .plan
        .iter()
        .map(|s| s.content.chars().count() / 30 + 1)
        .sum();
    let height = (rows as f32 * 18. + total as f32 * 4. + 14.).min(220.);
    // Na pílula só cabe a contagem.
    let titled = !floating || open > 0.;
    let bar = if turn.running {
        theme.info
    } else if done == total {
        theme.ok
    } else {
        theme.warn
    };
    let number = turn.number;
    let (id, store) = (thread_id.to_owned(), store.clone());
    let selector = move || {
        if floating {
            "plan-card".to_owned()
        } else {
            format!("steps-record-{number}")
        }
    };
    let head = div()
        .id(SharedString::from(format!(
            "steps-head-{thread_id}-{number}"
        )))
        .debug_selector(move || format!("steps-head-{number}"))
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .py(px(7.))
        .cursor_pointer()
        .hover(|head| head.bg(rgb(theme.hover)))
        .on_click(move |_, _, cx| {
            store.update(cx, |s, cx| {
                s.flip_steps(&id, number);
                cx.notify();
            });
        })
        .when(titled, |head| {
            head.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme.fg))
                    .when(floating, |title| title.opacity(open))
                    .child(headline(turn)),
            )
        })
        .child(
            div()
                .flex_none()
                .when(!titled, |count| count.flex_1())
                .text_color(rgb(theme.mut_))
                .child(trf!("{done} de {total}", "{done} of {total}")),
        )
        .child(components::icon(
            if open > 0.5 {
                "chevron-down"
            } else {
                "chevron-right"
            },
            11.,
            theme.mut_,
        ));
    Some(
        div()
            .debug_selector(selector)
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .when(!floating, |card| card.mb(px(6.)))
            .when(floating, |card| card.shadow_lg())
            .rounded(px(crate::theme::radius::MD))
            .bg(rgb(theme.pane))
            .border_1()
            .border_color(rgb(theme.line))
            .overflow_hidden()
            .text_size(px(12.))
            .child(head)
            .child(
                div().h(px(2.)).w_full().bg(rgb(theme.line)).child(
                    div()
                        .h_full()
                        .w(relative(done as f32 / total as f32))
                        .bg(rgb(bar)),
                ),
            )
            .when(open > 0., |card| {
                card.child(
                    div()
                        .id(SharedString::from(format!(
                            "steps-list-{thread_id}-{number}"
                        )))
                        .debug_selector(move || format!("steps-list-{number}"))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .px(px(10.))
                        .py(px(7.))
                        .max_h(px(if open < 1. { height * open } else { 220. }))
                        .opacity(open)
                        .overflow_y_scroll()
                        .children(
                            turn.plan
                                .iter()
                                .enumerate()
                                .map(|(index, step)| row(theme, turn, index, step)),
                        ),
                )
            })
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn conversation_only_moves_when_the_margin_is_too_small() {
        assert_eq!(room_needed(1600.), 0.);
        assert_eq!(room_needed(1208.), 0.);
        assert_eq!(room_needed(1100.), 108.);
        assert_eq!(room_needed(700.), SHIFT);
    }

    #[core::prelude::v1::test]
    fn panel_opens_by_default_and_moves_smoothly() {
        let start = Instant::now();
        let mut chat = Chat::default();
        chat.apply_live("turn_started", 1, &serde_json::json!({"prompt": "x"}));
        let entries =
            ["a", "b", "c"].map(|c| serde_json::json!({"content": c, "status": "pending"}));
        chat.apply_live("plan", 1, &serde_json::json!({ "entries": entries }));
        let at = |chat: &Chat, ms| {
            let now = chat.steps_shown.unwrap_or(start) + Duration::from_millis(ms);
            pose(chat, true, false, now).map(|(_, pose)| (pose.presence, pose.open))
        };
        assert_eq!(at(&chat, 0), Some((0., 1.)), "não nasceu aberto");
        let (half, _) = at(&chat, 250).unwrap();
        assert!(half > 0. && half < 1.);
        assert_eq!(at(&chat, 900), Some((1., 1.)));

        chat.turns[0].steps_flipped = true;
        let toggled = Instant::now();
        chat.steps_toggled = Some(toggled);
        let closing = pose(&chat, true, false, toggled + Duration::from_millis(250));
        let open = closing.unwrap().1.open;
        assert!(open > 0. && open < 1., "fechou de um salto: {open}");

        // Recolhido quando termina: sai como pílula, sem reabrir.
        chat.apply_live("turn_finished", 1, &serde_json::json!({}));
        let (_, finished, _) = chat.steps_left.unwrap();
        let leaving = pose(&chat, true, false, finished).unwrap().1;
        assert_eq!((leaving.presence, leaving.open), (1., 0.));
        assert!(pose(&chat, true, false, finished + LEAVE).is_none());
    }
}
