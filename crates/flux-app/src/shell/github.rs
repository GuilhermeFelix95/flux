//! Aba GitHub do painel direito: listas, detalhes, ações e a confirmação delas.

use flux_protocol::{
    GhProblem, GitCheckState, GithubAction, GithubComment, GithubPrItem, GithubPull, GithubRun,
    MergeMethod, tr, trf,
};
use gpui_kit::component::input::Textarea;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{Shell, right_panel::RightPanelMode};
use crate::{
    blocks::{
        chat::markdown_text_view,
        panel::{quiet, segment, segmented},
        review::{DiffRow, diff_content_view},
    },
    components::{self, ButtonKind, icon},
    state::github::{
        GithubDetail, GithubPanel, GithubReviewCard, GithubSub, GithubTab, GithubView,
    },
    theme::{MONO_FONT, Theme, radius},
};

/// Linhas desenhadas de uma vez; acima disso o diff é lido por arquivo.
const DIFF_ROWS: usize = 1_500;

/// O que o campo de texto vai enviar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Compose {
    Comment,
    ReviewComment,
    RequestChanges,
}

/// Ação que pede confirmação. O commit é o que estava na tela ao abrir.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GithubConfirm {
    Merge {
        number: u64,
        head: String,
        base: String,
        branch: String,
        method: MergeMethod,
        methods: Vec<MergeMethod>,
        pending: usize,
        failed: usize,
    },
    Approve {
        number: u64,
        head: String,
    },
    Close {
        number: u64,
        issue: bool,
    },
}

#[derive(Debug, Default)]
pub(crate) struct GithubUi {
    pub compose: Option<Compose>,
    pub confirm: Option<GithubConfirm>,
    /// Arquivo cujo diff está aberto.
    pub file: Option<String>,
    /// Detalhe a que `compose` e `file` pertencem.
    view: GithubView,
    /// Pedir mudanças a partir do card do chat, depois que o PR abrir.
    request_changes: Option<u64>,
}

fn method_label(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Squash => tr!("Squash e merge", "Squash and merge"),
        MergeMethod::Merge => tr!("Merge commit", "Merge commit"),
        MergeMethod::Rebase => tr!("Rebase e merge", "Rebase and merge"),
    }
}

/// Linhas do arquivo escolhido, a partir do cabeçalho dele.
pub(crate) fn file_rows<'a>(rows: &'a [DiffRow], path: &str) -> &'a [DiffRow] {
    let header = |row: &DiffRow| matches!(row, DiffRow::FileHeader { .. });
    let Some(start) = rows
        .iter()
        .position(|row| matches!(row, DiffRow::FileHeader { path: p, .. } if p == path))
    else {
        return &[];
    };
    let len = rows[start + 1..]
        .iter()
        .position(header)
        .map_or(rows.len() - start, |next| next + 1);
    &rows[start..start + len]
}

fn duration(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    }
}

fn mark(theme: Theme, id: impl Into<ElementId>, state: GitCheckState) -> AnyElement {
    let slot = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(14.));
    match state {
        GitCheckState::Passed => slot.child(icon("check", 12., theme.ok)),
        GitCheckState::Failed => slot.child(icon("x", 12., theme.bad)),
        GitCheckState::Running => slot.child(components::spinner(id, 11., theme.info)),
        GitCheckState::Queued => slot.child(components::dot(theme.mut_)),
        GitCheckState::Skipped => slot.child(components::dot(theme.line)),
    }
    .into_any_element()
}

fn note(theme: Theme, text: impl Into<SharedString>) -> Div {
    div()
        .px_3()
        .py_2()
        .text_size(px(12.))
        .text_color(rgb(theme.mut_))
        .child(text.into())
}

fn heading(theme: Theme, text: impl Into<SharedString>) -> Div {
    div()
        .px_3()
        .pt_3()
        .pb_1()
        .text_size(px(10.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(theme.mut_))
        .child(text.into())
}

fn title_block(theme: Theme, title: &str, meta: String) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(3.))
        .px_3()
        .py_2()
        .child(
            div()
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme.fg))
                .child(title.to_owned()),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(rgb(theme.mut_))
                .child(meta),
        )
}

/// Linha clicável de lista: título, segunda linha discreta e estado à direita.
fn entry(
    theme: Theme,
    id: impl Into<ElementId>,
    title: &str,
    meta: String,
    end: Option<AnyElement>,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .mx_1()
        .px_2()
        .py(px(7.))
        .rounded(px(radius::MD))
        .cursor_pointer()
        .hover(|row| row.bg(rgb(theme.hover)))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.5))
                        .text_color(rgb(theme.fg))
                        .child(title.to_owned()),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.))
                        .text_color(rgb(theme.mut_))
                        .child(meta),
                ),
        )
        .children(end)
}

impl Shell {
    /// Abre o PR na aba GitHub, como o card de alterações pede.
    pub(crate) fn open_github_pull(
        &mut self,
        number: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_right_panel_mode(RightPanelMode::Github, window, cx);
        if !self.review_open || self.review_closing {
            self.open_review(cx);
        }
        self.store.update(cx, |s, cx| {
            s.set_github_visible(true);
            s.open_github(GithubView::Pull(number));
            cx.notify();
        });
        cx.notify();
    }

    /// Aplica o que o daemon devolveu e que mexe em campos de texto.
    pub(super) fn sync_github(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (view, sent, prefill) = self.store.update(cx, |s, _| {
            let sent = std::mem::take(&mut s.gh.sent);
            let prefill = s.gh.prefill.take();
            (s.gh.view, sent, prefill)
        });
        if self.github_ui.view != view {
            let request_changes = self.github_ui.request_changes;
            self.github_ui = GithubUi {
                view,
                request_changes,
                ..Default::default()
            };
        }
        if let (GithubView::Pull(number), Some(target)) = (view, self.github_ui.request_changes)
            && number == target
        {
            self.github_ui.request_changes = None;
            self.github_ui.compose = Some(Compose::RequestChanges);
            self.gh_input
                .update(cx, |input, cx| input.focus(window, cx));
        }
        if sent {
            self.github_ui.compose = None;
            self.gh_input
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        // O pedido vai para o campo da conversa (ou direto, quando `auto_send`).
        let Some(prefill) = prefill else {
            return;
        };
        let thread = prefill.thread.clone();
        self.open_linked_thread(&thread, window, cx);
        if prefill.auto_send {
            let text = prefill.text;
            let card = prefill.review_card;
            self.store.update(cx, |s, cx| {
                if let Some(card) = card {
                    s.add_github_review_card(&thread, card);
                }
                s.prompt(&thread, &text, &[]);
                cx.notify();
            });
            return;
        }
        if let Some(composer) = self.composers.get(&thread) {
            let text = prefill.text;
            composer.input.update(cx, |input, cx| {
                let draft = input.value().trim_end().to_owned();
                let text = if draft.is_empty() {
                    text
                } else {
                    format!("{draft}\n\n{text}")
                };
                input.set_value(text, window, cx);
                input.focus(window, cx);
            });
        } else {
            // Conversa ainda abrindo: tenta no próximo quadro.
            self.store.update(cx, |s, _| s.gh.prefill = Some(prefill));
        }
    }

    pub(super) fn github_panel_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let store = self.store.read(cx);
        let usable = store.connected && store.ui_privileged;
        let has_project = store.focused_workspace().is_some();
        let panel = &store.gh;
        let overview = panel.overview.clone();
        let detail = panel.detail.clone();
        let (tab, view, error, busy) = (panel.tab, panel.view, panel.error.clone(), panel.busy);

        let body = div()
            .id("gh-scroll")
            .debug_selector(|| "gh-scroll".to_owned())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pb_3();
        let shell = div()
            .id("gh-panel")
            .debug_selector(|| "gh-panel".to_owned())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0();
        let empty = |text: &str| shell_empty(theme, text.to_owned()).into_any_element();
        if !usable {
            return empty(tr!(
                "O GitHub só está disponível na janela principal do Flux conectada ao daemon.",
                "GitHub is only available in the main Flux window connected to the daemon."
            ));
        }
        if !has_project {
            return empty(tr!("Selecione um projeto.", "Select a project."));
        }
        let Some(overview) = overview else {
            return match error {
                Some(error) => empty(&error),
                None => empty(tr!("Consultando o GitHub…", "Loading from GitHub…")),
            };
        };
        match overview.problem {
            Some(GhProblem::Missing) => {
                return shell_empty(
                    theme,
                    tr!(
                        "Instale o GitHub CLI (gh) para usar esta aba.",
                        "Install the GitHub CLI (gh) to use this tab."
                    )
                    .into(),
                )
                .child(
                    components::button(
                        "gh-install",
                        theme,
                        ButtonKind::Secondary,
                        "cli.github.com",
                    )
                    .on_click(|_, _, cx| cx.open_url("https://cli.github.com")),
                )
                .into_any_element();
            }
            Some(GhProblem::LoggedOut) => {
                return empty(tr!(
                    "Conecte sua conta: rode `gh auth login` num terminal.",
                    "Connect your account: run `gh auth login` in a terminal."
                ));
            }
            None => {}
        }
        if overview.repo.is_none() {
            return empty(tr!(
                "Este projeto não tem remoto no GitHub.",
                "This project has no GitHub remote."
            ));
        }

        let body = body
            .children(error.map(|error| {
                div()
                    .px_3()
                    .py_2()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.bad))
                    .child(error)
            }))
            .children(busy.map(|busy| note(theme, busy)));
        let content = match (view, detail) {
            (GithubView::List, _) => self.github_list(body, tab, cx),
            (GithubView::Pull(_), Some(GithubDetail::Pull(pr))) => self.github_pull(body, &pr, cx),
            (GithubView::Issue(_), Some(GithubDetail::Issue(issue))) => {
                let state = issue.state == "OPEN";
                let number = issue.number;
                let weak = cx.entity().downgrade();
                let url = issue.url.clone();
                body.child(self.github_back("Issues", url, cx))
                    .child(title_block(
                        theme,
                        &issue.title,
                        format!(
                            "#{number} · {} · {}",
                            issue.author,
                            issue.state.to_lowercase()
                        ),
                    ))
                    .child({
                        let mut bar = div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .pb_2();
                        if state {
                            bar = bar.child(
                                components::button(
                                    "gh-analyze-issue",
                                    theme,
                                    ButtonKind::Secondary,
                                    tr!("Analisar issue", "Analyze issue"),
                                )
                                .debug_selector(|| "gh-analyze-issue".to_owned())
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.store.update(cx, |s, cx| {
                                            s.github_send_mode("analyze_issue", number, true, None);
                                            cx.notify();
                                        });
                                    },
                                )),
                            );
                        }
                        bar.child(self.github_to_agent(
                            "gh-quote-issue",
                            tr!("Citar", "Quote"),
                            "quote_issue",
                            number,
                            cx,
                        ))
                    })
                    .child(div().px_3().child(markdown_text_view(
                        format!("gh-issue-{number}").into(),
                        issue.body.clone().into(),
                        false,
                        12.,
                        theme,
                        Some(weak.clone()),
                    )))
                    .children(self.github_comments("issue", &issue.comments, cx))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .pt_2()
                            .child(self.github_compose_button(
                                "gh-comment",
                                tr!("Comentar", "Comment"),
                                Compose::Comment,
                                cx,
                            ))
                            .child(div().flex_1())
                            .child(
                                quiet(
                                    theme,
                                    "gh-issue-state",
                                    if state {
                                        tr!("Fechar issue", "Close issue")
                                    } else {
                                        tr!("Reabrir issue", "Reopen issue")
                                    },
                                    theme.mut_,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if state {
                                            this.github_ui.confirm = Some(GithubConfirm::Close {
                                                number,
                                                issue: true,
                                            });
                                            cx.notify();
                                        } else {
                                            this.github_act(
                                                GithubAction::Reopen {
                                                    number,
                                                    issue: true,
                                                },
                                                cx,
                                            );
                                        }
                                    },
                                )),
                            ),
                    )
                    .children(self.github_composer(number, "", cx))
            }
            (GithubView::Run(_), Some(GithubDetail::Run(run))) => self.github_run(body, &run, cx),
            _ => body
                .child(self.github_back(tr!("Voltar", "Back"), String::new(), cx))
                .child(note(theme, tr!("Carregando…", "Loading…"))),
        };
        let tabs = (view == GithubView::List).then(|| self.github_tabs(cx));
        shell.children(tabs).child(content).into_any_element()
    }

    fn github_tabs(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let panel = &self.store.read(cx).gh;
        let tab = panel.tab;
        let (pulls, issues) = panel
            .overview
            .as_ref()
            .map_or((0, 0), |o| (o.open.len(), o.issues.len()));
        let running = panel.overview.as_ref().is_some_and(|o| {
            o.runs
                .iter()
                .any(|r| matches!(r.state, GitCheckState::Running | GitCheckState::Queued))
        });
        let button = |id: &'static str, label: String, target: GithubTab| {
            segment(theme, id, label, tab == target)
                .debug_selector(move || id.to_owned())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        s.set_github_tab(target);
                        cx.notify();
                    });
                }))
        };
        div().flex().px_2().py_2().child(
            segmented(
                theme,
                vec![
                    button("gh-tab-pulls", format!("PRs {pulls}"), GithubTab::Pulls),
                    button(
                        "gh-tab-issues",
                        format!("Issues {issues}"),
                        GithubTab::Issues,
                    ),
                    button("gh-tab-actions", "Actions".into(), GithubTab::Actions)
                        .gap_1()
                        .when(running, |tab| tab.child(components::dot(theme.info))),
                ],
            )
            .flex_1(),
        )
    }

    fn github_open(&mut self, view: GithubView, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| {
            s.open_github(view);
            cx.notify();
        });
        cx.notify();
    }

    fn github_act(&mut self, action: GithubAction, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| {
            s.github_action(action);
            cx.notify();
        });
        cx.notify();
    }

    fn github_list(
        &self,
        body: Stateful<Div>,
        tab: GithubTab,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let Some(overview) = self.store.read(cx).gh.overview.clone() else {
            return body;
        };
        let pull_row = |pr: &GithubPrItem, cx: &mut Context<Self>| {
            let number = pr.number;
            let mut meta = format!("#{number} · {} · {}", pr.author, pr.branch);
            if pr.draft {
                meta.push_str(tr!(" · rascunho", " · draft"));
            }
            if pr.review == "APPROVED" {
                meta.push_str(tr!(" · aprovado", " · approved"));
            } else if pr.review == "CHANGES_REQUESTED" {
                meta.push_str(tr!(" · mudanças pedidas", " · changes requested"));
            }
            entry(
                theme,
                ("gh-pr", number as usize),
                &pr.title,
                meta,
                pr.checks
                    .map(|state| mark(theme, ("gh-pr-check", number as usize), state)),
            )
            .debug_selector(move || format!("gh-pr-{number}"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.github_open(GithubView::Pull(number), cx);
            }))
        };
        match tab {
            GithubTab::Pulls => {
                let show_approved = self.store.read(cx).gh.show_approved;
                let pending: Vec<_> = overview
                    .open
                    .iter()
                    .filter(|pr| pr.review != "APPROVED")
                    .collect();
                let approved: Vec<_> = overview
                    .open
                    .iter()
                    .filter(|pr| pr.review == "APPROVED")
                    .collect();
                let mut body = body.child(heading(theme, tr!("ABERTOS", "OPEN")));
                if pending.is_empty() {
                    body = body.child(note(
                        theme,
                        if approved.is_empty() {
                            tr!("Nenhum PR aberto.", "No open PRs.")
                        } else {
                            tr!(
                                "Nenhum PR aguardando revisão.",
                                "No PRs waiting for review."
                            )
                        },
                    ));
                }
                for pr in pending {
                    body = body.child(pull_row(pr, cx));
                }
                if !approved.is_empty() {
                    let count = approved.len();
                    body = body.child(
                        div().flex().px_1().child(
                            quiet(
                                theme,
                                "gh-show-approved",
                                if show_approved {
                                    trf!("Ocultar aprovados ({count})", "Hide approved ({count})")
                                } else {
                                    trf!("Aprovados ({count})", "Approved ({count})")
                                },
                                theme.mut_,
                            )
                            .debug_selector(|| "gh-show-approved".to_owned())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |s, cx| {
                                    s.gh.show_approved = !s.gh.show_approved;
                                    cx.notify();
                                });
                            })),
                        ),
                    );
                    if show_approved {
                        for pr in approved {
                            body = body.child(pull_row(pr, cx));
                        }
                    }
                }
                if !overview.merged.is_empty() {
                    body = body.child(heading(theme, tr!("MESCLADOS", "MERGED")));
                    for pr in &overview.merged {
                        body = body.child(pull_row(pr, cx));
                    }
                }
                body
            }
            GithubTab::Issues => {
                let mut body = body.child(heading(theme, tr!("ABERTAS", "OPEN")));
                if overview.issues.is_empty() {
                    body = body.child(note(theme, tr!("Nenhuma issue aberta.", "No open issues.")));
                }
                for issue in &overview.issues {
                    let number = issue.number;
                    let mut meta = format!("#{number} · {}", issue.author);
                    for label in &issue.labels {
                        meta.push_str(" · ");
                        meta.push_str(label);
                    }
                    body = body.child(
                        entry(
                            theme,
                            ("gh-issue", number as usize),
                            &issue.title,
                            meta,
                            None,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.github_open(GithubView::Issue(number), cx);
                        })),
                    );
                }
                body
            }
            GithubTab::Actions => {
                let mut body = body.child(heading(theme, tr!("EXECUÇÕES", "RUNS")));
                if overview.runs.is_empty() {
                    body = body.child(note(theme, tr!("Nenhuma execução.", "No runs.")));
                }
                for run in &overview.runs {
                    let id = run.id;
                    body = body.child(
                        entry(
                            theme,
                            ("gh-run", id as usize),
                            &run.title,
                            format!("{} · {} · {}", run.workflow, run.branch, run.event),
                            Some(mark(theme, ("gh-run-mark", id as usize), run.state)),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.github_open(GithubView::Run(id), cx);
                        })),
                    );
                }
                body
            }
        }
    }

    fn github_back(&self, label: &str, url: String, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        div()
            .flex()
            .items_center()
            .justify_between()
            .px_1()
            .pt_1()
            .child(
                quiet(theme, "gh-back", format!("‹ {label}"), theme.mut_)
                    .debug_selector(|| "gh-back".to_owned())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.github_open(GithubView::List, cx);
                    })),
            )
            .children((!url.is_empty()).then(|| {
                quiet(
                    theme,
                    "gh-web",
                    tr!("abrir no GitHub ↗", "open on GitHub ↗"),
                    theme.mut_,
                )
                .on_click(move |_, _, cx| cx.open_url(&url))
            }))
    }

    /// Botão que manda um pedido pronto para o campo da conversa.
    fn github_to_agent(
        &self,
        id: &'static str,
        label: &'static str,
        kind: &'static str,
        number: u64,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        quiet(self.theme, id, label, self.theme.acc)
            .debug_selector(move || id.to_owned())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.store.update(cx, |s, cx| {
                    s.github_send(kind, number);
                    cx.notify();
                });
            }))
    }

    fn github_compose_button(
        &self,
        id: &'static str,
        label: &'static str,
        compose: Compose,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        quiet(self.theme, id, label, self.theme.fg)
            .debug_selector(move || id.to_owned())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.github_ui.compose = Some(compose);
                this.gh_input
                    .update(cx, |input, cx| input.focus(window, cx));
                cx.notify();
            }))
    }

    fn github_composer(&self, number: u64, head: &str, cx: &mut Context<Self>) -> Option<Div> {
        let compose = self.github_ui.compose?;
        let theme = self.theme;
        let head = head.to_owned();
        let label = match compose {
            Compose::Comment => tr!("Comentar", "Comment"),
            Compose::ReviewComment => tr!("Enviar review", "Submit review"),
            Compose::RequestChanges => tr!("Pedir mudanças", "Request changes"),
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .px_3()
                .pt_2()
                .child(
                    div()
                        .rounded(px(radius::MD))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .child(Textarea::new(&self.gh_input).appearance(false)),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            components::button(
                                "gh-compose-cancel",
                                theme,
                                ButtonKind::Secondary,
                                tr!("Cancelar", "Cancel"),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.github_ui.compose = None;
                                cx.notify();
                            })),
                        )
                        .child(
                            components::button(
                                "gh-compose-send",
                                theme,
                                ButtonKind::Primary,
                                label,
                            )
                            .debug_selector(|| "gh-compose-send".to_owned())
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let body = this.gh_input.read(cx).value().trim().to_owned();
                                    if body.is_empty() {
                                        return;
                                    }
                                    let review = |event: &str| GithubAction::Review {
                                        number,
                                        head: head.clone(),
                                        event: event.into(),
                                        body: body.clone(),
                                    };
                                    let action = match compose {
                                        Compose::Comment => GithubAction::Comment {
                                            number,
                                            body: body.clone(),
                                        },
                                        Compose::ReviewComment => review("COMMENT"),
                                        Compose::RequestChanges => review("REQUEST_CHANGES"),
                                    };
                                    this.github_act(action, cx);
                                },
                            )),
                        ),
                ),
        )
    }

    fn github_comments(
        &self,
        scope: &str,
        comments: &[GithubComment],
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = self.theme;
        let weak = cx.entity().downgrade();
        comments
            .iter()
            .enumerate()
            .map(|(index, comment)| {
                let state = match comment.review.as_deref() {
                    Some("APPROVED") => Some((tr!("aprovou", "approved"), theme.ok)),
                    Some("CHANGES_REQUESTED") => {
                        Some((tr!("pediu mudanças", "requested changes"), theme.warn))
                    }
                    Some(_) => Some(("review", theme.mut_)),
                    None => None,
                };
                let place = comment.path.as_ref().map(|path| match comment.line {
                    Some(line) => format!("{path}:{line}"),
                    None => path.clone(),
                });
                components::card(theme)
                    .mx_3()
                    .mt_2()
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .text_size(px(11.5))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme.fg))
                                    .child(comment.author.clone()),
                            )
                            .children(
                                state.map(|(text, color)| div().text_color(rgb(color)).child(text)),
                            ),
                    )
                    .children(place.map(|place| {
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(10.5))
                            .text_color(rgb(theme.mut_))
                            .child(place)
                    }))
                    .children((!comment.body.is_empty()).then(|| {
                        markdown_text_view(
                            format!("gh-{scope}-comment-{index}").into(),
                            comment.body.clone().into(),
                            false,
                            12.,
                            theme,
                            Some(weak.clone()),
                        )
                    }))
                    .into_any_element()
            })
            .collect()
    }

    fn github_pull(
        &self,
        body: Stateful<Div>,
        pr: &GithubPull,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let panel: &GithubPanel = &self.store.read(cx).gh;
        let sub = panel.sub;
        let diff = panel.diff.as_ref().map(|(_, rows)| rows.clone());
        let repo = panel.overview.as_ref().and_then(|o| o.repo.clone());
        let busy = panel.busy.is_some();
        let number = pr.number;
        let open = pr.state == "OPEN";
        let own = repo.as_ref().is_some_and(|r| r.viewer == pr.author);

        let failed = pr
            .checks
            .iter()
            .filter(|c| c.state == GitCheckState::Failed)
            .count();
        let pending = pr
            .checks
            .iter()
            .filter(|c| matches!(c.state, GitCheckState::Running | GitCheckState::Queued))
            .count();

        let sub_button = |id: &'static str, label: String, target: GithubSub| {
            segment(theme, id, label, sub == target)
                .debug_selector(move || id.to_owned())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        s.set_github_sub(target);
                        cx.notify();
                    });
                }))
        };
        let subs = segmented(
            theme,
            vec![
                sub_button(
                    "gh-sub-summary",
                    tr!("Resumo", "Summary").into(),
                    GithubSub::Summary,
                ),
                sub_button(
                    "gh-sub-commits",
                    format!("Commits {}", pr.commits.len()),
                    GithubSub::Commits,
                ),
                sub_button(
                    "gh-sub-files",
                    trf!("Arquivos {}", "Files {}", pr.files.len()),
                    GithubSub::Files,
                ),
                sub_button(
                    "gh-sub-talk",
                    trf!("Conversa {}", "Talk {}", pr.comments.len()),
                    GithubSub::Conversation,
                ),
            ],
        );
        let mut meta = format!(
            "#{number} · {} → {} · +{} −{}",
            pr.branch, pr.base, pr.additions, pr.deletions
        );
        if !open {
            meta.push_str(" · ");
            meta.push_str(&pr.state.to_lowercase());
        } else if pr.draft {
            meta.push_str(tr!(" · rascunho", " · draft"));
        }
        let review_card = repo.as_ref().map(|r| GithubReviewCard {
            repo: r.slug.clone(),
            number,
            title: pr.title.clone(),
            author: pr.author.clone(),
            branch: pr.branch.clone(),
            base: pr.base.clone(),
            head: pr.head.clone(),
            url: pr.url.clone(),
            draft: pr.draft,
            mergeable: pr.mergeable.clone(),
        });
        let mut chat_bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_3()
            .pt_2()
            .pb_1();
        if open {
            chat_bar = chat_bar.child(
                components::button(
                    "gh-review-pr",
                    theme,
                    ButtonKind::Secondary,
                    tr!("Revisar PR", "Review PR"),
                )
                .debug_selector(|| "gh-review-pr".to_owned())
                .on_click(cx.listener(move |this, _, _, cx| {
                    let card = review_card.clone();
                    this.store.update(cx, |s, cx| {
                        s.github_send_mode("review_pr", number, true, card);
                        cx.notify();
                    });
                })),
            );
        }
        let chat_bar = chat_bar.child(self.github_to_agent(
            "gh-quote-pr",
            tr!("Citar", "Quote"),
            "quote_pr",
            number,
            cx,
        ));
        let mut body = body
            .child(self.github_back("PRs", pr.url.clone(), cx))
            .child(title_block(theme, &pr.title, meta))
            .child(chat_bar)
            .child(div().px_2().child(subs));

        match sub {
            GithubSub::Summary => {
                if !pr.checks.is_empty() {
                    let total = pr.checks.len();
                    let label = if failed > 0 {
                        trf!(
                            "CHECKS · {failed} de {total} com falha",
                            "CHECKS · {failed} of {total} failing"
                        )
                    } else if pending > 0 {
                        trf!(
                            "CHECKS · {pending} de {total} em andamento",
                            "CHECKS · {pending} of {total} running"
                        )
                    } else {
                        trf!("CHECKS · {total}", "CHECKS · {total}")
                    };
                    body = body.child(heading(theme, label));
                    for (index, check) in pr.checks.iter().enumerate() {
                        let url = check.url.clone();
                        body =
                            body.child(
                                div()
                                    .id(("gh-check", index))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .px_3()
                                    .py(px(3.))
                                    .text_size(px(12.))
                                    .when_some(url, |row, url| {
                                        row.cursor_pointer()
                                            .hover(|row| row.bg(rgb(theme.hover)))
                                            .on_click(move |_, _, cx| cx.open_url(&url))
                                    })
                                    .child(mark(theme, ("gh-check-mark", index), check.state))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(rgb(theme.fg))
                                            .child(check.name.clone()),
                                    )
                                    .children(check.seconds.map(|s| {
                                        div().text_color(rgb(theme.mut_)).child(duration(s))
                                    })),
                            );
                    }
                    if open && failed > 0 {
                        body = body.child(div().flex().px_1().child(self.github_to_agent(
                            "gh-fix-ci",
                            tr!("Corrigir CI com o agente →", "Fix CI with the agent →"),
                            "ci",
                            number,
                            cx,
                        )));
                    }
                }
                if open && pr.mergeable == "CONFLICTING" {
                    body = body
                        .child(
                            div()
                                .px_3()
                                .pt_2()
                                .text_size(px(12.))
                                .text_color(rgb(theme.warn))
                                .child(tr!(
                                    "Há conflitos com a branch de destino.",
                                    "There are conflicts with the base branch."
                                )),
                        )
                        .child(div().flex().px_1().child(self.github_to_agent(
                            "gh-fix-conflict",
                            tr!("Resolver com o agente →", "Resolve with the agent →"),
                            "conflict",
                            number,
                            cx,
                        )));
                }
                if !pr.body.is_empty() {
                    let weak = cx.entity().downgrade();
                    body = body
                        .child(heading(theme, tr!("DESCRIÇÃO", "DESCRIPTION")))
                        .child(div().px_3().child(markdown_text_view(
                            format!("gh-pr-body-{number}").into(),
                            pr.body.clone().into(),
                            false,
                            12.,
                            theme,
                            Some(weak),
                        )));
                }
            }
            GithubSub::Commits => {
                for commit in &pr.commits {
                    body = body.child(
                        div()
                            .flex()
                            .gap_2()
                            .px_3()
                            .py(px(4.))
                            .text_size(px(12.))
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_color(rgb(theme.mut_))
                                    .child(commit.oid.chars().take(7).collect::<String>()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(rgb(theme.fg))
                                    .child(commit.title.clone()),
                            )
                            .child(
                                div()
                                    .text_color(rgb(theme.mut_))
                                    .child(commit.author.clone()),
                            ),
                    );
                }
            }
            GithubSub::Files => {
                let selected = self
                    .github_ui
                    .file
                    .clone()
                    .filter(|path| pr.files.iter().any(|f| &f.path == path))
                    .or_else(|| pr.files.first().map(|f| f.path.clone()));
                for (index, file) in pr.files.iter().enumerate() {
                    let path = file.path.clone();
                    let on = selected.as_ref() == Some(&path);
                    body = body.child(
                        div()
                            .id(("gh-file", index))
                            .debug_selector(move || format!("gh-file-{index}"))
                            .flex()
                            .gap_2()
                            .mx_1()
                            .px_2()
                            .py(px(3.))
                            .rounded(px(radius::MD))
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .when(on, |row| row.bg(rgb(theme.raise)))
                            .hover(|row| row.bg(rgb(theme.hover)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.github_ui.file = Some(path.clone());
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(rgb(theme.fg))
                                    .child(file.path.clone()),
                            )
                            .child(
                                div()
                                    .text_color(rgb(theme.ok))
                                    .child(format!("+{}", file.additions)),
                            )
                            .child(
                                div()
                                    .text_color(rgb(theme.bad))
                                    .child(format!("−{}", file.deletions)),
                            ),
                    );
                }
                match (diff, selected) {
                    (Some(rows), Some(path)) => {
                        let (lines, _) = diff_content_view(
                            file_rows(&rows, &path),
                            Some(&path),
                            DIFF_ROWS,
                            theme,
                            self.line_note.as_ref(),
                            &self.line_note_input,
                            cx,
                        );
                        body = body.child(div().pt_2().px_1().children(lines));
                    }
                    (None, _) => {
                        body = body.child(note(theme, tr!("Carregando o diff…", "Loading diff…")));
                    }
                    _ => {}
                }
            }
            GithubSub::Conversation => {
                if pr.comments.is_empty() {
                    body = body.child(note(theme, tr!("Sem comentários.", "No comments.")));
                } else {
                    body = body
                        .children(self.github_comments("pr", &pr.comments, cx))
                        .child(div().flex().px_1().pt_1().child(self.github_to_agent(
                            "gh-answer",
                            tr!("Enviar ao agente →", "Send to the agent →"),
                            "review",
                            number,
                            cx,
                        )));
                }
            }
        }

        // Ações do PR: só a principal tem preenchimento.
        let head = pr.head.clone();
        let mut actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_3()
            .pt_3();
        if open && !own {
            let head = head.clone();
            actions = actions.child(
                components::button(
                    "gh-approve",
                    theme,
                    ButtonKind::Secondary,
                    tr!("Aprovar", "Approve"),
                )
                .debug_selector(|| "gh-approve".to_owned())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.github_ui.confirm = Some(GithubConfirm::Approve {
                        number,
                        head: head.clone(),
                    });
                    cx.notify();
                })),
            );
        }
        let methods = repo.map(|r| r.merge_methods).unwrap_or_default();
        if open
            && !pr.draft
            && !busy
            && pr.mergeable != "CONFLICTING"
            && let Some(first) = methods.first().copied()
        {
            let confirm = GithubConfirm::Merge {
                number,
                head: head.clone(),
                base: pr.base.clone(),
                branch: pr.branch.clone(),
                method: first,
                methods,
                pending,
                failed,
            };
            actions = actions.child(
                components::button("gh-merge", theme, ButtonKind::Primary, method_label(first))
                    .debug_selector(|| "gh-merge".to_owned())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.github_ui.confirm = Some(confirm.clone());
                        cx.notify();
                    })),
            );
        }
        actions = actions.child(self.github_compose_button(
            "gh-comment",
            tr!("Comentar", "Comment"),
            Compose::Comment,
            cx,
        ));
        if open {
            actions = actions.child(self.github_compose_button(
                "gh-review",
                tr!("Revisar", "Review"),
                Compose::ReviewComment,
                cx,
            ));
            if !own {
                actions = actions.child(self.github_compose_button(
                    "gh-request-changes",
                    tr!("Pedir mudanças", "Request changes"),
                    Compose::RequestChanges,
                    cx,
                ));
            }
        }
        if pr.state != "MERGED" {
            actions = actions.child(div().flex_1()).child(
                quiet(
                    theme,
                    "gh-pr-state",
                    if open {
                        tr!("Fechar PR", "Close PR")
                    } else {
                        tr!("Reabrir PR", "Reopen PR")
                    },
                    theme.mut_,
                )
                .debug_selector(|| "gh-pr-state".to_owned())
                .on_click(cx.listener(move |this, _, _, cx| {
                    if open {
                        this.github_ui.confirm = Some(GithubConfirm::Close {
                            number,
                            issue: false,
                        });
                        cx.notify();
                    } else {
                        this.github_act(
                            GithubAction::Reopen {
                                number,
                                issue: false,
                            },
                            cx,
                        );
                    }
                })),
            );
        }
        body.child(actions)
            .children(self.github_composer(number, &head, cx))
    }

    fn github_run(
        &self,
        body: Stateful<Div>,
        run: &GithubRun,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let panel = &self.store.read(cx).gh;
        let open_job = panel.open_job;
        let logs = panel.logs.clone();
        let id = run.item.id;
        let done = !matches!(
            run.item.state,
            GitCheckState::Running | GitCheckState::Queued
        );
        let failed = run.jobs.iter().any(|j| j.state == GitCheckState::Failed);
        let rerun = |button: &'static str, label: &'static str, failed_only: bool| {
            quiet(theme, button, label, theme.fg)
                .debug_selector(move || button.to_owned())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.github_act(
                        GithubAction::Rerun {
                            run: id,
                            failed_only,
                        },
                        cx,
                    );
                }))
        };
        let reruns = done.then(|| {
            div()
                .flex()
                .gap_1()
                .px_1()
                .when(failed, |row| {
                    row.child(rerun(
                        "gh-rerun-failed",
                        tr!("Reexecutar falhas", "Re-run failed"),
                        true,
                    ))
                })
                .child(rerun(
                    "gh-rerun",
                    tr!("Reexecutar tudo", "Re-run all"),
                    false,
                ))
        });
        let mut body = body
            .child(self.github_back("Actions", run.item.url.clone(), cx))
            .child(title_block(
                theme,
                &run.item.title,
                format!(
                    "{} · {} · {}",
                    run.item.workflow, run.item.branch, run.item.event
                ),
            ))
            .children(reruns);
        for job in &run.jobs {
            let job_id = job.id;
            let finished = !matches!(job.state, GitCheckState::Running | GitCheckState::Queued);
            // Job rodando ou com falha já mostra os passos.
            let expanded = open_job == Some(job_id)
                || (open_job.is_none()
                    && matches!(job.state, GitCheckState::Running | GitCheckState::Failed));
            body = body.child(
                div()
                    .id(("gh-job", job_id as usize))
                    .debug_selector(move || format!("gh-job-{job_id}"))
                    .flex()
                    .items_center()
                    .gap_2()
                    .mx_1()
                    .px_2()
                    .py(px(5.))
                    .rounded(px(radius::MD))
                    .cursor_pointer()
                    .hover(|row| row.bg(rgb(theme.hover)))
                    .text_size(px(12.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.store.update(cx, |s, cx| {
                            s.toggle_github_job(job_id, finished);
                            cx.notify();
                        });
                    }))
                    .child(mark(theme, ("gh-job-mark", job_id as usize), job.state))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(theme.fg))
                            .child(job.name.clone()),
                    )
                    .children(
                        job.seconds
                            .map(|s| div().text_color(rgb(theme.mut_)).child(duration(s))),
                    ),
            );
            if !expanded {
                continue;
            }
            for (index, step) in job.steps.iter().enumerate() {
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .pl(px(30.))
                        .pr_3()
                        .py(px(2.))
                        .text_size(px(11.5))
                        .child(mark(
                            theme,
                            ("gh-step", job_id as usize * 1000 + index),
                            step.state,
                        ))
                        .child(
                            div()
                                .truncate()
                                .text_color(rgb(theme.mut_))
                                .child(step.name.clone()),
                        ),
                );
            }
            match logs.get(&job_id) {
                Some(Some(log)) => {
                    body = body.child(
                        div()
                            .id(("gh-log", job_id as usize))
                            .mx_3()
                            .mt_1()
                            .p_2()
                            .max_h(px(320.))
                            .overflow_y_scroll()
                            .rounded(px(radius::MD))
                            .bg(rgb(theme.bg))
                            .font_family(MONO_FONT)
                            .text_size(px(10.5))
                            .text_color(rgb(theme.mut_))
                            .child(log.to_string()),
                    );
                }
                Some(None) => {
                    body = body.child(note(theme, tr!("Carregando o log…", "Loading log…")));
                }
                None if finished && open_job != Some(job_id) => {
                    body = body.child(note(
                        theme,
                        tr!(
                            "Clique no job para ver o log.",
                            "Click the job to see the log."
                        ),
                    ));
                }
                None if !finished => {
                    body = body.child(note(
                        theme,
                        tr!(
                            "O log completo aparece quando o job terminar.",
                            "The full log appears when the job finishes."
                        ),
                    ));
                }
                None => {}
            }
        }
        if failed {
            body = body.child(div().flex().px_1().pt_1().child(self.github_to_agent(
                "gh-fix-run",
                tr!("Corrigir com o agente →", "Fix with the agent →"),
                "run",
                id,
                cx,
            )));
        }
        body
    }

    pub(super) fn github_confirm_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let confirm = self.github_ui.confirm.clone()?;
        let theme = self.theme;
        let mut content = div().flex().flex_col().gap_3();
        let (title, ok, action) = match &confirm {
            GithubConfirm::Merge {
                number,
                head,
                base,
                branch,
                method,
                methods,
                pending,
                failed,
            } => {
                let mut options = div().flex().flex_col().gap_1();
                for (index, option) in methods.iter().copied().enumerate() {
                    let on = option == *method;
                    options = options.child(
                        components::row(("gh-method", index), theme, on)
                            .debug_selector(move || format!("gh-method-{index}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(GithubConfirm::Merge { method, .. }) =
                                    &mut this.github_ui.confirm
                                {
                                    *method = option;
                                    cx.notify();
                                }
                            }))
                            .child(components::dot(if on { theme.fg } else { theme.line }))
                            .child(method_label(option)),
                    );
                }
                let warning = if *failed > 0 {
                    Some(trf!(
                        "{failed} check(s) com falha",
                        "{failed} failing check(s)"
                    ))
                } else if *pending > 0 {
                    Some(trf!(
                        "{pending} check(s) ainda em andamento",
                        "{pending} check(s) still running"
                    ))
                } else {
                    None
                };
                content = content
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(theme.mut_))
                            .child(format!("{branch} → {base}")),
                    )
                    .child(options)
                    .children(warning.map(|warning| {
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(theme.warn))
                            .child(warning)
                    }));
                (
                    trf!("Fazer merge do #{number}?", "Merge #{number}?"),
                    tr!("Fazer merge", "Merge"),
                    GithubAction::Merge {
                        number: *number,
                        method: *method,
                        head: head.clone(),
                    },
                )
            }
            GithubConfirm::Approve { number, head } => (
                trf!("Aprovar o #{number}?", "Approve #{number}?"),
                tr!("Aprovar", "Approve"),
                GithubAction::Review {
                    number: *number,
                    head: head.clone(),
                    event: "APPROVE".into(),
                    body: String::new(),
                },
            ),
            GithubConfirm::Close { number, issue } => (
                trf!("Fechar o #{number}?", "Close #{number}?"),
                tr!("Fechar", "Close"),
                GithubAction::Close {
                    number: *number,
                    issue: *issue,
                },
            ),
        };
        let header = div()
            .text_size(px(14.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(theme.fg))
            .child(title);
        let dialog = components::dialog("gh-confirm-box", theme, 380.)
            .child(header)
            .child(content)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        components::button(
                            "gh-confirm-cancel",
                            theme,
                            ButtonKind::Secondary,
                            tr!("Cancelar", "Cancel"),
                        )
                        .debug_selector(|| "gh-confirm-cancel".to_owned())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.github_ui.confirm = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        components::button("gh-confirm-ok", theme, ButtonKind::Primary, ok)
                            .debug_selector(|| "gh-confirm-ok".to_owned())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.github_ui.confirm = None;
                                this.github_act(action.clone(), cx);
                            })),
                    ),
            );
        Some(
            components::backdrop("gh-confirm-backdrop")
                .bg(rgba(0x0000_0099))
                .child(dialog)
                .into_any_element(),
        )
    }
}

/// Card nativo de decisão exibido no chat para PRs enviados por "Revisar PR".
/// Os botões reutilizam o fluxo seguro de confirmação do painel GitHub — o agente
/// nunca aprova nem faz merge sozinho.
pub(crate) fn github_review_cards(
    store: &Entity<crate::state::Store>,
    thread_id: &str,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Option<Div> {
    let (cards, overview, detail, busy) = {
        let s = store.read(cx);
        let cards = s.gh.review_cards.get(thread_id)?.clone();
        if cards.is_empty() {
            return None;
        }
        (
            cards,
            s.gh.overview.clone(),
            s.gh.detail.clone(),
            s.gh.busy.is_some(),
        )
    };
    let repo = overview.as_ref().and_then(|o| o.repo.as_ref());
    let methods = repo.map(|r| r.merge_methods.clone()).unwrap_or_default();

    let mut stack = div().flex().flex_col().gap_2().mb_2();
    for card in cards {
        let number = card.number;
        let thread = thread_id.to_owned();
        let detail_pr = match &detail {
            Some(GithubDetail::Pull(pr)) if pr.number == number => Some(pr.as_ref()),
            _ => None,
        };
        let open_item = overview
            .as_ref()
            .and_then(|o| o.open.iter().find(|p| p.number == number));
        let merged_item = overview
            .as_ref()
            .and_then(|o| o.merged.iter().find(|p| p.number == number));

        let state = if let Some(pr) = detail_pr {
            pr.state.as_str()
        } else if merged_item.is_some() {
            "MERGED"
        } else if let Some(item) = open_item {
            item.state.as_str()
        } else {
            "OPEN"
        };
        let review = open_item.map(|p| p.review.as_str()).unwrap_or_default();
        let open = state == "OPEN";
        let author = detail_pr
            .map(|pr| pr.author.as_str())
            .or_else(|| open_item.map(|p| p.author.as_str()))
            .unwrap_or(card.author.as_str());
        let own = repo.is_some_and(|r| r.viewer == author);
        let draft = detail_pr.map(|pr| pr.draft).unwrap_or(card.draft);
        let mergeable = detail_pr
            .map(|pr| pr.mergeable.as_str())
            .unwrap_or(card.mergeable.as_str());
        let head = detail_pr
            .map(|pr| pr.head.clone())
            .unwrap_or_else(|| card.head.clone());

        let (badge_label, badge_color) = if state == "MERGED" {
            (tr!("Mesclado", "Merged"), theme.ok)
        } else if state == "CLOSED" {
            (tr!("Fechado", "Closed"), theme.mut_)
        } else if review == "APPROVED" {
            (tr!("Aprovado", "Approved"), theme.ok)
        } else if review == "CHANGES_REQUESTED" {
            (tr!("Mudanças pedidas", "Changes requested"), theme.warn)
        } else {
            (tr!("Aberto", "Open"), theme.acc)
        };

        let mut actions = div().flex().flex_wrap().items_center().gap_2().pt_1();
        if open && !busy {
            if !own && review != "APPROVED" {
                let approve_head = head.clone();
                actions = actions.child(
                    components::button(
                        ("gh-card-approve", number as usize),
                        theme,
                        ButtonKind::Secondary,
                        tr!("Aprovar", "Approve"),
                    )
                    .debug_selector(move || format!("gh-card-approve-{number}"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.github_ui.confirm = Some(GithubConfirm::Approve {
                            number,
                            head: approve_head.clone(),
                        });
                        cx.notify();
                    })),
                );
            }
            if !draft
                && mergeable != "CONFLICTING"
                && let Some(first) = methods.first().copied()
            {
                let pending = detail_pr
                    .map(|pr| {
                        pr.checks
                            .iter()
                            .filter(|c| {
                                matches!(c.state, GitCheckState::Running | GitCheckState::Queued)
                            })
                            .count()
                    })
                    .unwrap_or(0);
                let failed = detail_pr
                    .map(|pr| {
                        pr.checks
                            .iter()
                            .filter(|c| c.state == GitCheckState::Failed)
                            .count()
                    })
                    .unwrap_or(0);
                let confirm = GithubConfirm::Merge {
                    number,
                    head: head.clone(),
                    base: card.base.clone(),
                    branch: card.branch.clone(),
                    method: first,
                    methods: methods.clone(),
                    pending,
                    failed,
                };
                actions = actions.child(
                    components::button(
                        ("gh-card-merge", number as usize),
                        theme,
                        ButtonKind::Primary,
                        method_label(first),
                    )
                    .debug_selector(move || format!("gh-card-merge-{number}"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.github_ui.confirm = Some(confirm.clone());
                        cx.notify();
                    })),
                );
            }
            if !own {
                actions = actions.child(
                    quiet(
                        theme,
                        ("gh-card-changes", number as usize),
                        tr!("Pedir mudanças", "Request changes"),
                        theme.fg,
                    )
                    .debug_selector(move || format!("gh-card-changes-{number}"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_github_pull(number, window, cx);
                        this.github_ui.request_changes = Some(number);
                        cx.notify();
                    })),
                );
            }
        }
        actions = actions.child(
            quiet(
                theme,
                ("gh-card-open", number as usize),
                tr!("Ver PR", "View PR"),
                theme.mut_,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_github_pull(number, window, cx);
            })),
        );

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
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(11.5))
                            .text_color(rgb(theme.mut_))
                            .child(format!("PR #{number}")),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme.fg))
                            .child(card.title.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_none()
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_family(MONO_FONT)
                            .text_color(rgb(badge_color))
                            .child(badge_label),
                    )
                    .child(
                        quiet(theme, ("gh-card-dismiss", number as usize), "×", theme.mut_)
                            .debug_selector(move || format!("gh-card-dismiss-{number}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.store.update(cx, |s, cx| {
                                    s.dismiss_github_review_card(&thread, number);
                                    cx.notify();
                                });
                            })),
                    ),
            );

        stack = stack.child(
            components::card(theme)
                .w_full()
                .flex()
                .flex_col()
                .gap_2()
                .px_3()
                .py_2p5()
                .debug_selector(move || format!("gh-review-card-{number}"))
                .child(header)
                .child(actions),
        );
    }
    Some(stack)
}

fn shell_empty(theme: Theme, text: String) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_3()
        .p_4()
        .text_center()
        .text_size(px(12.))
        .text_color(rgb(theme.mut_))
        .child(text)
}

#[cfg(test)]
mod tests {
    use super::file_rows;
    use crate::blocks::review::parse_unified_diff;

    #[test]
    fn diff_is_sliced_to_the_chosen_file() {
        let rows = parse_unified_diff(
            "diff --git a/a b/a\n@@ -1 +1 @@\n-x\n+y\ndiff --git a/b b/b\n@@ -1 +1 @@\n+z\n",
        );
        assert_eq!(file_rows(&rows, "a").len(), 4);
        assert_eq!(file_rows(&rows, "b").len(), 3);
        assert!(file_rows(&rows, "c").is_empty());
    }
}
