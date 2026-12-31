//! Seletor interativo de perguntas estruturadas (`flux_ask_question`).

use flux_protocol::{QuestionAnswer, QuestionRequest, QuestionResponse, QuestionSpec, tr, trf};
use gpui_kit::component::{
    Sizable,
    input::{Input, InputState},
};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    components::{ButtonKind, button, icon},
    motion,
    shell::Shell,
    theme::Theme,
};

/// Remove o marcador `(Recommended)` ou `(Recomendado)` do texto da opção.
pub fn strip_recommended_tag(raw: &str) -> (String, bool) {
    const TAGS: [&str; 2] = ["(Recommended)", "(Recomendado)"];
    let trimmed = raw.trim();
    for tag in TAGS {
        if let Some(idx) = trimmed.to_ascii_lowercase().find(&tag.to_ascii_lowercase()) {
            let before = trimmed[..idx].trim_end();
            let after = trimmed[idx + tag.len()..].trim_start();
            let cleaned = match (before.is_empty(), after.is_empty()) {
                (true, _) => after.to_owned(),
                (_, true) => before.to_owned(),
                _ => format!("{before} {after}"),
            };
            return (cleaned, true);
        }
    }
    (trimmed.to_owned(), false)
}

/// Estado puro da navegação e seleção por pergunta (testável sem GPUI).
#[derive(Debug, Clone)]
pub struct QuestionState {
    pub request_id: String,
    pub step: usize,
    /// Índices selecionados por pergunta; `options.len()` representa a opção `Outro`.
    pub selected: Vec<Vec<usize>>,
    pub cursor: usize,
}

impl QuestionState {
    pub fn new(req: &QuestionRequest) -> Self {
        let selected = req
            .questions
            .iter()
            .map(|q| {
                if let Some(idx) = q.options.iter().position(|o| strip_recommended_tag(o).1) {
                    vec![idx]
                } else {
                    Vec::new()
                }
            })
            .collect();
        Self {
            request_id: req.request_id.clone(),
            step: 0,
            selected,
            cursor: 0,
        }
    }

    pub fn other_index(q: &QuestionSpec) -> usize {
        q.options.len()
    }

    pub fn is_selected(&self, step: usize, idx: usize) -> bool {
        self.selected
            .get(step)
            .is_some_and(|list| list.contains(&idx))
    }

    pub fn toggle_option(&mut self, q: &QuestionSpec, idx: usize) {
        let max_idx = Self::other_index(q);
        if idx > max_idx {
            return;
        }
        self.cursor = idx;
        let Some(list) = self.selected.get_mut(self.step) else {
            return;
        };
        if q.multi_select {
            if let Some(pos) = list.iter().position(|&v| v == idx) {
                list.remove(pos);
            } else {
                list.push(idx);
                list.sort_unstable();
            }
        } else {
            list.clear();
            list.push(idx);
        }
    }

    pub fn ensure_other_selected(&mut self, q: &QuestionSpec) {
        let other = Self::other_index(q);
        self.cursor = other;
        let Some(list) = self.selected.get_mut(self.step) else {
            return;
        };
        if q.multi_select {
            if !list.contains(&other) {
                list.push(other);
                list.sort_unstable();
            }
        } else {
            list.clear();
            list.push(other);
        }
    }

    pub fn move_cursor(&mut self, q: &QuestionSpec, delta: isize) {
        let count = q.options.len() + 1;
        let next = (self.cursor as isize + delta).rem_euclid(count as isize);
        self.cursor = next as usize;
    }

    pub fn go_back(&mut self) -> bool {
        if self.step > 0 {
            self.step -= 1;
            self.cursor = self
                .selected
                .get(self.step)
                .and_then(|s| s.first().copied())
                .unwrap_or(0);
            true
        } else {
            false
        }
    }

    /// Avança para a próxima pergunta; retorna `true` se já estava na última.
    pub fn advance(&mut self, total: usize) -> bool {
        if self.step + 1 < total {
            self.step += 1;
            self.cursor = self
                .selected
                .get(self.step)
                .and_then(|s| s.first().copied())
                .unwrap_or(0);
            false
        } else {
            true
        }
    }

    pub fn build_response(
        &self,
        req: &QuestionRequest,
        custom_texts: &[String],
    ) -> QuestionResponse {
        let answers = req
            .questions
            .iter()
            .enumerate()
            .map(|(si, q)| {
                let other_idx = Self::other_index(q);
                let picks = self.selected.get(si).cloned().unwrap_or_default();
                let mut selected = Vec::new();
                let mut custom = None;
                for idx in picks {
                    if idx < q.options.len() {
                        selected.push(q.options[idx].clone());
                    } else if idx == other_idx {
                        let text = custom_texts
                            .get(si)
                            .map(|s| s.trim())
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned);
                        custom = text;
                    }
                }
                QuestionAnswer {
                    question: q.question.clone(),
                    selected,
                    custom,
                }
            })
            .collect();
        QuestionResponse {
            request_id: req.request_id.clone(),
            cancelled: false,
            answers,
        }
    }
}

/// Rascunho ativo no `Shell`, incluindo os `InputState` de `Outro` por pergunta.
pub struct QuestionDraft {
    pub state: QuestionState,
    pub custom_inputs: Vec<Entity<InputState>>,
    pub _subs: Vec<Subscription>,
}

impl QuestionDraft {
    pub fn is_other_focused(&self, window: &Window, cx: &App) -> bool {
        self.custom_inputs
            .get(self.state.step)
            .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))
    }

    pub fn custom_texts(&self, cx: &App) -> Vec<String> {
        self.custom_inputs
            .iter()
            .map(|input| input.read(cx).value().to_string())
            .collect()
    }
}

/// Card interativo ancorado logo acima do composer.
pub fn question_card(
    req: &QuestionRequest,
    draft: &QuestionDraft,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnimationElement<Stateful<Div>> {
    let total = req.questions.len();
    let step = draft.state.step.min(total.saturating_sub(1));
    let q = &req.questions[step];
    let other_idx = QuestionState::other_index(q);
    let other_selected = draft.state.is_selected(step, other_idx);
    let is_last = step + 1 >= total;

    // Indicadores de passo (`• •`)
    let dots = (0..total).map(|i| {
        let color = if i == step {
            theme.acc
        } else if i < step {
            theme.ok
        } else {
            theme.line
        };
        div()
            .size(px(if i == step { 7. } else { 6. }))
            .rounded_full()
            .bg(rgb(color))
    });

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme.acc))
                        .child(trf!(
                            "Pergunta {} de {}",
                            "Question {} of {}",
                            step + 1,
                            total
                        )),
                )
                .child(
                    div()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(crate::theme::radius::SM))
                        .bg(rgb(theme.raise))
                        .text_size(px(10.5))
                        .text_color(rgb(theme.mut_))
                        .child(if q.multi_select {
                            tr!("Múltipla escolha", "Multiple choice")
                        } else {
                            tr!("Escolha única", "Single choice")
                        }),
                ),
        )
        .child(div().flex().items_center().gap(px(5.)).children(dots));

    let option_rows = q.options.iter().enumerate().map(|(idx, raw_opt)| {
        let (label, recommended) = strip_recommended_tag(raw_opt);
        let selected = draft.state.is_selected(step, idx);
        let focused = draft.state.cursor == idx;
        let tid = req.thread_id.clone();

        let indicator = if q.multi_select {
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(14.))
                .rounded(px(crate::theme::radius::SM))
                .border_1()
                .border_color(rgb(if selected { theme.fg } else { theme.mut_ }))
                .when(selected, |d| d.bg(rgb(theme.fg)))
                .when(selected, |d| d.child(icon("check", 10., theme.pane)))
        } else {
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(14.))
                .rounded_full()
                .border_1()
                .border_color(rgb(if selected { theme.fg } else { theme.mut_ }))
                .when(selected, |d| {
                    d.child(div().size(px(7.)).rounded_full().bg(rgb(theme.fg)))
                })
        };

        div()
            .id(SharedString::from(format!(
                "q-opt-{}-{step}-{idx}",
                req.request_id
            )))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(7.))
            .rounded(px(crate::theme::radius::MD))
            .border_1()
            .border_color(rgb(if selected {
                theme.acc
            } else if focused {
                theme.focus
            } else {
                theme.line
            }))
            .bg(rgb(if selected {
                theme.raise
            } else if focused {
                theme.hover
            } else {
                theme.pane
            }))
            .cursor_pointer()
            .hover(|d| d.bg(rgb(theme.hover)))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_question_option(&tid, idx, window, cx);
            }))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(18.))
                    .rounded(px(crate::theme::radius::SM))
                    .bg(rgb(theme.raise))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme.mut_))
                    .child(format!("{}", idx + 1)),
            )
            .child(indicator)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.5))
                    .text_color(rgb(theme.fg))
                    .child(label),
            )
            .when(recommended, |row| {
                row.child(
                    div()
                        .flex_none()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(crate::theme::radius::SM))
                        .bg(rgb(theme.raise))
                        .border_1()
                        .border_color(rgb(theme.acc))
                        .text_size(px(10.))
                        .text_color(rgb(theme.acc))
                        .child(tr!("Recomendado", "Recommended")),
                )
            })
    });

    // Opção final fixa: Outro
    let tid_other = req.thread_id.clone();
    let other_focused = draft.state.cursor == other_idx;
    let other_input = draft.custom_inputs.get(step).cloned();
    let other_row = div()
        .id(SharedString::from(format!(
            "q-opt-{}-{step}-other",
            req.request_id
        )))
        .flex()
        .flex_col()
        .gap(px(6.))
        .px(px(10.))
        .py(px(7.))
        .rounded(px(crate::theme::radius::MD))
        .border_1()
        .border_color(rgb(if other_selected {
            theme.acc
        } else if other_focused {
            theme.focus
        } else {
            theme.line
        }))
        .bg(rgb(if other_selected {
            theme.raise
        } else if other_focused {
            theme.hover
        } else {
            theme.pane
        }))
        .cursor_pointer()
        .hover(|d| d.bg(rgb(theme.hover)))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.select_question_option(&tid_other, other_idx, window, cx);
        }))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(18.))
                        .rounded(px(crate::theme::radius::SM))
                        .bg(rgb(theme.raise))
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.mut_))
                        .child(format!("{}", other_idx + 1)),
                )
                .child(if q.multi_select {
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(14.))
                        .rounded(px(crate::theme::radius::SM))
                        .border_1()
                        .border_color(rgb(if other_selected {
                            theme.acc
                        } else {
                            theme.mut_
                        }))
                        .when(other_selected, |d| d.bg(rgb(theme.fg)))
                        .when(other_selected, |d| d.child(icon("check", 10., theme.pane)))
                } else {
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(14.))
                        .rounded_full()
                        .border_1()
                        .border_color(rgb(if other_selected {
                            theme.acc
                        } else {
                            theme.mut_
                        }))
                        .when(other_selected, |d| {
                            d.child(div().size(px(7.)).rounded_full().bg(rgb(theme.fg)))
                        })
                })
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.5))
                        .text_color(rgb(theme.fg))
                        .child(tr!("Outro", "Other")),
                ),
        )
        .when(other_selected, |box_| {
            box_.when_some(other_input, |b, input| {
                b.child(
                    div()
                        .pl(px(26.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(Input::new(&input).appearance(true).small()),
                )
            })
        });

    let tid_cancel = req.thread_id.clone();
    let tid_back = req.thread_id.clone();
    let tid_next = req.thread_id.clone();

    let footer = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .pt(px(4.))
        .border_t_1()
        .border_color(rgb(theme.line))
        .child(
            div()
                .id(SharedString::from(format!("q-cancel-{}", req.request_id)))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(crate::theme::radius::MD))
                .text_size(px(11.5))
                .text_color(rgb(theme.mut_))
                .cursor_pointer()
                .hover(|d| d.bg(rgb(theme.hover)).text_color(rgb(theme.fg)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.cancel_question(&tid_cancel, cx);
                }))
                .child(tr!("Cancelar (Esc)", "Cancel (Esc)")),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .when(step > 0, |right| {
                    right.child(
                        div()
                            .id(SharedString::from(format!("q-back-{}", req.request_id)))
                            .px(px(10.))
                            .py(px(5.))
                            .rounded(px(crate::theme::radius::MD))
                            .border_1()
                            .border_color(rgb(theme.line))
                            .bg(rgb(theme.raise))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme.fg))
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(theme.hover)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.question_go_back(&tid_back, window, cx);
                            }))
                            .child(tr!("Voltar", "Back")),
                    )
                })
                .child(
                    button(
                        SharedString::from(format!("q-next-{}", req.request_id)),
                        theme,
                        ButtonKind::Primary,
                        if is_last {
                            tr!("Enviar respostas (Enter)", "Send answers (Enter)")
                        } else {
                            tr!("Próxima", "Next")
                        },
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.question_advance_or_submit(&tid_next, window, cx);
                    })),
                ),
        );

    div()
        .id(SharedString::from(format!("q-card-{}", req.request_id)))
        .flex()
        .flex_col()
        .gap(px(8.))
        .mb(px(8.))
        .p(px(12.))
        .rounded(px(crate::theme::radius::LG))
        .bg(rgb(theme.pane))
        .border_1()
        .border_color(rgb(theme.acc))
        .shadow_md()
        .child(header)
        .child(
            div()
                .text_size(px(13.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme.fg))
                .child(q.question.clone()),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(5.))
                .children(option_rows)
                .child(other_row),
        )
        .child(footer)
        .with_animation(
            SharedString::from(format!("q-card-anim-{}", req.request_id)),
            motion::anim(motion::OVERLAY_MS),
            |el, delta| el.mt(px(12.0 * (1.0 - delta))).opacity(delta),
        )
}

/// Duração (em segundos) antes de ocultar o card `Respostas enviadas` mantendo o histórico.
pub const ANSWERED_DISMISS_SECS: u64 = 5;

/// Rótulo de contagem regressiva (`Fecha em 5s` .. `Fecha em 1s`); `None` após 5s.
pub fn answered_countdown_label(elapsed_secs: u64) -> Option<String> {
    if elapsed_secs >= ANSWERED_DISMISS_SECS {
        None
    } else {
        Some(trf!(
            "Fecha em {}s",
            "Closes in {}s",
            ANSWERED_DISMISS_SECS - elapsed_secs
        ))
    }
}

/// Resumo compacto exibido temporariamente (5s) após responder ou cancelar.
/// Após o prazo, o card desaparece mantendo o histórico em `Store::answered_questions`.
pub fn answered_questions_summary(
    responses: &[QuestionResponse],
    countdowns: &std::collections::HashMap<String, std::time::Instant>,
    now: std::time::Instant,
    theme: Theme,
) -> Option<Div> {
    let visible: Vec<(&QuestionResponse, Option<String>)> = responses
        .iter()
        .filter_map(|resp| {
            let elapsed = countdowns
                .get(&resp.request_id)
                .map(|at| now.saturating_duration_since(*at).as_secs())?;
            let label = answered_countdown_label(elapsed)?;
            Some((resp, Some(label)))
        })
        .collect();
    if visible.is_empty() {
        return None;
    }
    let cards = visible.into_iter().map(|(resp, countdown)| {
        if resp.cancelled {
            return div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .px(px(10.))
                .py(px(6.))
                .rounded(px(crate::theme::radius::MD))
                .bg(rgb(theme.pane))
                .border_1()
                .border_color(rgb(theme.line))
                .text_size(px(11.5))
                .text_color(rgb(theme.mut_))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(icon("x", 11., theme.mut_))
                        .child(tr!("Perguntas canceladas", "Questions cancelled")),
                )
                .when_some(countdown, |d, lbl| {
                    d.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(rgb(theme.mut_))
                            .child(lbl),
                    )
                });
        }
        let rows = resp.answers.iter().enumerate().map(|(idx, ans)| {
            let mut parts: Vec<String> = ans
                .selected
                .iter()
                .map(|s| strip_recommended_tag(s).0)
                .collect();
            if let Some(custom) = ans.custom.as_deref().filter(|s| !s.is_empty()) {
                parts.push(custom.to_owned());
            }
            let summary = if parts.is_empty() {
                "—".to_owned()
            } else {
                parts.join(", ")
            };
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .when(idx > 0, |d| {
                    d.pt_2().border_t_1().border_color(rgb(theme.line))
                })
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.mut_))
                        .child(ans.question.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(7.))
                        .child(
                            div()
                                .flex_none()
                                .mt(px(6.))
                                .size(px(5.))
                                .rounded_full()
                                .bg(rgb(theme.fg)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme.fg))
                                .child(summary),
                        ),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(crate::theme::radius::MD))
            .bg(rgb(theme.pane))
            .border_1()
            .border_color(rgb(theme.line))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme.ok))
                            .child(icon("check", 12., theme.ok))
                            .child(tr!("Respostas enviadas", "Answers sent")),
                    )
                    .when_some(countdown, |d, lbl| {
                        d.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(rgb(theme.mut_))
                                .child(lbl),
                        )
                    }),
            )
            .children(rows)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_request() -> QuestionRequest {
        QuestionRequest {
            request_id: "q_1".into(),
            thread_id: "thr_1".into(),
            questions: vec![
                QuestionSpec {
                    question: "Qual runtime?".into(),
                    options: vec!["Python (Recomendado)".into(), "Node".into()],
                    multi_select: false,
                },
                QuestionSpec {
                    question: "Quais controles?".into(),
                    options: vec!["Input".into(), "Lista".into(), "Tabela".into()],
                    multi_select: true,
                },
            ],
        }
    }

    #[core::prelude::v1::test]
    fn strip_recommended_tag_handles_pt_and_en() {
        assert_eq!(
            strip_recommended_tag("Sidebar direita (Recomendado)"),
            ("Sidebar direita".into(), true)
        );
        assert_eq!(
            strip_recommended_tag("(Recommended) Python"),
            ("Python".into(), true)
        );
        assert_eq!(strip_recommended_tag("Node"), ("Node".into(), false));
    }

    #[core::prelude::v1::test]
    fn navigation_back_and_forth_preserves_answers() {
        let req = sample_request();
        let mut st = QuestionState::new(&req);
        // Pré-seleciona opção recomendada na pergunta 1.
        assert_eq!(st.selected[0], vec![0]);
        assert!(!st.go_back());

        // Troca para Node na pergunta 1, avança para pergunta 2.
        st.toggle_option(&req.questions[0], 1);
        assert!(!st.advance(req.questions.len()));
        assert_eq!(st.step, 1);

        // Multi-select na pergunta 2 + opção Outro.
        st.toggle_option(&req.questions[1], 0);
        st.ensure_other_selected(&req.questions[1]);
        assert_eq!(st.selected[1], vec![0, 3]);

        // Volta para pergunta 1 e confirma que ambas as seleções foram preservadas.
        assert!(st.go_back());
        assert_eq!(st.step, 0);
        assert_eq!(st.selected[0], vec![1]);
        assert_eq!(st.selected[1], vec![0, 3]);

        // Avança e valida payload final com texto em Outro.
        assert!(!st.advance(req.questions.len()));
        assert!(st.advance(req.questions.len()));
        let resp = st.build_response(&req, &["".into(), "Gráfico simples".into()]);
        assert!(!resp.cancelled);
        assert_eq!(resp.answers[0].selected, vec!["Node"]);
        assert_eq!(resp.answers[0].custom, None);
        assert_eq!(resp.answers[1].selected, vec!["Input"]);
        assert_eq!(resp.answers[1].custom.as_deref(), Some("Gráfico simples"));
    }

    #[core::prelude::v1::test]
    fn single_select_replaces_and_multi_select_toggles() {
        let req = sample_request();
        let mut st = QuestionState::new(&req);
        st.toggle_option(&req.questions[0], 1);
        assert_eq!(st.selected[0], vec![1]);
        st.toggle_option(&req.questions[0], 0);
        assert_eq!(st.selected[0], vec![0]);

        st.step = 1;
        st.toggle_option(&req.questions[1], 0);
        st.toggle_option(&req.questions[1], 2);
        assert_eq!(st.selected[1], vec![0, 2]);
        st.toggle_option(&req.questions[1], 0);
        assert_eq!(st.selected[1], vec![2]);
    }

    #[core::prelude::v1::test]
    fn answered_card_countdown_runs_5s_to_1s_then_hides() {
        assert_eq!(answered_countdown_label(0).as_deref(), Some("Fecha em 5s"));
        assert_eq!(answered_countdown_label(1).as_deref(), Some("Fecha em 4s"));
        assert_eq!(answered_countdown_label(2).as_deref(), Some("Fecha em 3s"));
        assert_eq!(answered_countdown_label(3).as_deref(), Some("Fecha em 2s"));
        assert_eq!(answered_countdown_label(4).as_deref(), Some("Fecha em 1s"));
        assert_eq!(answered_countdown_label(5), None);
        assert_eq!(answered_countdown_label(10), None);
    }
}
