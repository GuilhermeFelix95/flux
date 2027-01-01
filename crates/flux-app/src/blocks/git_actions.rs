//! Próximos passos de Git no rodapé do card de alterações.

use crate::components::{self, ButtonKind};
use flux_protocol::{
    GhProblem, GitAction, GitCheckState, GitFlow, Identity, Thread, WorkspaceStatus, tr, trf,
};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{shell::Shell, state::git::GitPanel, theme::Theme};

pub struct CommitForm<'a> {
    pub message: &'a Entity<TextareaState>,
    pub branch: &'a Entity<InputState>,
    pub name: &'a Entity<InputState>,
    pub email: &'a Entity<InputState>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Steps {
    commit: bool,
    push: bool,
    create_pr: bool,
    /// Número e commit do PR que pode receber merge.
    merge: Option<(u64, String)>,
}

fn steps(status: &WorkspaceStatus, flow: &GitFlow) -> Steps {
    let open = flow.pr.as_ref().filter(|pr| pr.state == "OPEN");
    let merged_here = flow
        .pr
        .as_ref()
        .is_some_and(|pr| pr.state == "MERGED" && flow.head.as_deref() == Some(&pr.head));
    let feature = flow.branch.is_some() && flow.branch != flow.default_branch;
    let unsent = flow.unpushed > 0 || (feature && !flow.published && flow.ahead > 0);
    Steps {
        commit: status.changes.iter().any(|c| !c.unpushed),
        push: flow.has_remote && flow.branch.is_some() && unsent,
        create_pr: flow.github
            && feature
            && flow.published
            && !unsent
            && flow.ahead > 0
            && open.is_none()
            && !merged_here
            && flow.pr_error.is_none()
            && flow.gh.is_none(),
        merge: open
            .filter(|pr| flow.unpushed == 0 && flow.head.as_deref() == Some(&pr.head))
            .map(|pr| (pr.number, pr.head.clone())),
    }
}

fn button(
    id: &'static str,
    label: impl Into<SharedString>,
    primary: bool,
    theme: Theme,
) -> Stateful<Div> {
    let kind = if primary {
        ButtonKind::Primary
    } else {
        ButtonKind::Secondary
    };
    components::button(id, theme, kind, label)
        .debug_selector(move || id.to_owned())
        .flex_1()
}

fn note(text: String, color: u32) -> Div {
    div().text_size(px(11.)).text_color(rgb(color)).child(text)
}

fn field(theme: Theme) -> Div {
    div()
        .px(px(8.))
        .py(px(4.))
        .rounded(px(crate::theme::radius::MD))
        .bg(rgb(theme.hover))
        .border_1()
        .border_color(rgb(theme.line))
        .text_size(px(12.))
}

fn run(
    action: GitAction,
    cx: &mut Context<Shell>,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<> {
    let shell = cx.weak_entity();
    move |_, _, cx| {
        let action = action.clone();
        let _ = shell.update(cx, |this, cx| {
            this.store.update(cx, |s, cx| {
                s.git_action(action);
                cx.notify();
            });
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub fn git_actions(
    panel: &GitPanel,
    status: &WorkspaceStatus,
    thread: &Thread,
    form: Option<CommitForm>,
    confirm_merge: Option<u64>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Option<AnyElement> {
    let flow = panel.flow.as_ref()?;
    let steps = steps(status, flow);
    let mut area = div().flex().flex_col().gap(px(8.)).px(px(10.)).pb(px(10.));

    if let Some(pr) = &flow.pr {
        let number = pr.number;
        let state = match pr.state.as_str() {
            "OPEN" => tr!("aberto", "open"),
            "MERGED" => tr!("com merge", "merged"),
            _ => tr!("fechado", "closed"),
        };
        let checks = match (pr.checks_failed, pr.checks_pending) {
            _ if pr.state != "OPEN" => String::new(),
            (0, 0) => String::new(),
            (0, n) => trf!(" · {n} checks em andamento", " · {n} checks running"),
            (n, _) => trf!(" · {n} checks falharam", " · {n} checks failed"),
        };
        area = area.child(
            note(
                format!("PR #{} {state}{checks} ›", pr.number),
                if pr.checks_failed > 0 && pr.state == "OPEN" {
                    theme.warn
                } else {
                    theme.acc
                },
            )
            .id("git-pr-link")
            .cursor_pointer()
            .on_click(
                cx.listener(move |this, _, window, cx| this.open_github_pull(number, window, cx)),
            ),
        );
        if pr.state == "OPEN" && !pr.checks.is_empty() {
            let rows = pr.checks.iter().enumerate().map(|(index, check)| {
                let (status, color) = match check.state {
                    GitCheckState::Queued => (tr!("Na fila", "Queued"), theme.mut_),
                    GitCheckState::Running => (tr!("Rodando", "Running"), theme.acc),
                    GitCheckState::Passed => (tr!("Passou", "Passed"), theme.ok),
                    GitCheckState::Skipped => (tr!("Ignorado", "Skipped"), theme.mut_),
                    GitCheckState::Failed => (tr!("Falhou", "Failed"), theme.bad),
                };
                let name = check.workflow.as_ref().map_or_else(
                    || check.name.clone(),
                    |workflow| format!("{workflow} / {}", check.name),
                );
                div()
                    .id(("git-ci-check", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .when_some(check.url.clone(), |row, url| {
                        row.cursor_pointer()
                            .hover(|row| row.bg(rgb(theme.hover)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_chat_link(&url, window, cx)
                            }))
                    })
                    .child(div().flex_none().size(px(5.)).rounded_full().bg(rgb(color)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .child(name),
                    )
                    .child(note(status.to_owned(), color).flex_none())
            });
            area = area.child(
                div()
                    .id("git-ci-checks")
                    .max_h(px(126.))
                    .overflow_y_scroll()
                    .rounded(px(crate::theme::radius::MD))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .children(rows),
            );
        }
        if pr.state == "OPEN" && pr.checks_failed > 0 && panel.busy.is_none() {
            if flow.head.as_deref() == Some(&pr.head) {
                let thread = thread.clone();
                area = area.child(
                    button("git-ci-fix", tr!("Corrigir CI", "Fix CI"), false, theme)
                        .tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(tr!(
                                "Enviar as falhas deste PR à conversa atual",
                                "Send this PR's failures to the current chat"
                            ))
                            .build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.store.update(cx, |store, cx| {
                                store.request_git_ci_fix(&thread);
                                cx.notify();
                            });
                        })),
                );
            } else {
                area = area.child(note(
                    tr!(
                        "O CI deste PR corresponde a outro commit.",
                        "This PR's CI belongs to another commit."
                    )
                    .into(),
                    theme.mut_,
                ));
            }
        }
    }
    if let Some(error) = panel.error.as_ref().or(flow.pr_error.as_ref()) {
        area = area.child(
            note(error.clone(), theme.bad)
                .id("git-error")
                .max_h(px(120.))
                .overflow_y_scroll(),
        );
    }
    if let Some(busy) = panel.busy {
        return Some(area.child(note(busy.into(), theme.mut_)).into_any_element());
    }

    // Primeiro commit nesta máquina: pede o autor antes da mensagem.
    if let Some(form) = &form
        && flow.missing_identity.is_some()
    {
        let (name, email) = (form.name.clone(), form.email.clone());
        area = area
            .child(note(
                tr!("Quem está fazendo este commit?", "Who is making this commit?").into(),
                theme.fg,
            ))
            .child(note(
                tr!(
                    "O nome e o e-mail assinam seus commits. Você só informa uma vez neste computador.",
                    "Your name and email sign your commits. You only enter them once on this computer."
                )
                .into(),
                theme.mut_,
            ))
            .child(field(theme).child(Input::new(form.name).appearance(false)))
            .child(field(theme).child(Input::new(form.email).appearance(false)))
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(
                        button("git-identity-cancel", tr!("Cancelar", "Cancel"), false, theme)
                            .on_click(cx.listener(|this, _, _, cx| this.close_commit_form(cx))),
                    )
                    .child(
                        button(
                            "git-identity-save",
                            tr!("Salvar e continuar", "Save and continue"),
                            true,
                            theme,
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| {
                                let identity = Identity {
                                    name: name.read(cx).value().to_string(),
                                    email: email.read(cx).value().to_string(),
                                };
                                this.store.update(cx, |s, cx| {
                                    s.git_action(GitAction::SetIdentity(identity));
                                    cx.notify();
                                });
                            }),
                        ),
                    ),
            );
        return Some(area.into_any_element());
    }

    if let Some(form) = form {
        let on_default = flow.branch == flow.default_branch;
        let staged = match flow.staged {
            0 => tr!(
                "Entram todos os arquivos alterados.",
                "All changed files will be included."
            )
            .to_owned(),
            1 => tr!(
                "Entra só o arquivo preparado (git add).",
                "Only the staged file will be included (git add)."
            )
            .to_owned(),
            n => trf!(
                "Entram só os {n} arquivos preparados (git add).",
                "Only the {n} staged files will be included (git add)."
            ),
        };
        let (ws, thread) = (thread.workspace_id.clone(), thread.id.clone());
        area = area
            .child(field(theme).child(Textarea::new(form.message).appearance(false)))
            .when(on_default, |a| {
                a.child(field(theme).child(Input::new(form.branch).appearance(false)))
            })
            .child(note(staged, theme.mut_))
            .child(
                button(
                    "git-generate",
                    if panel.generating() {
                        tr!(
                            "Gerando mensagem… (cancelar)",
                            "Generating message… (cancel)"
                        )
                    } else {
                        tr!(
                            "Gerar mensagem em segundo plano",
                            "Generate message in background"
                        )
                    },
                    false,
                    theme,
                )
                .flex_none()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        if s.git_panel().is_some_and(GitPanel::generating) {
                            s.cancel_commit_message(&ws);
                        } else {
                            s.request_commit_message(&ws, &thread);
                        }
                        cx.notify();
                    });
                })),
            )
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(
                        button("git-commit-cancel", tr!("Cancelar", "Cancel"), false, theme)
                            .on_click(cx.listener(|this, _, _, cx| this.close_commit_form(cx))),
                    )
                    .child(
                        button("git-commit-confirm", "Commit", true, theme)
                            .on_click(cx.listener(|this, _, _, cx| this.submit_commit(cx))),
                    ),
            );
        return Some(area.into_any_element());
    }

    if let (Some(number), Some((open, head))) = (confirm_merge, steps.merge.clone())
        && number == open
    {
        let base = flow
            .pr
            .as_ref()
            .map(|pr| pr.base.clone())
            .unwrap_or_default();
        area = area
            .child(note(
                trf!(
                    "Merge do PR #{number} em {base}? Não dá para desfazer por aqui.",
                    "Merge PR #{number} into {base}? This can't be undone here."
                ),
                theme.warn,
            ))
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(
                        button("git-merge-cancel", tr!("Cancelar", "Cancel"), false, theme)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_merge = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        button(
                            "git-merge-confirm",
                            tr!("Confirmar merge", "Confirm merge"),
                            true,
                            theme,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.confirm_merge = None;
                            let head = head.clone();
                            this.store.update(cx, |s, cx| {
                                s.git_action(GitAction::MergePr { number, head });
                                cx.notify();
                            });
                        })),
                    ),
            );
        return Some(area.into_any_element());
    }

    if let Some(problem) = flow.gh {
        let (text, id, label) = match problem {
            GhProblem::Missing => (
                tr!(
                    "Para abrir e juntar pull requests, instale o GitHub CLI e depois verifique de novo.",
                    "To open and merge pull requests, install the GitHub CLI and check again."
                ),
                "git-gh-install",
                tr!("Como instalar", "How to install"),
            ),
            GhProblem::LoggedOut => (
                tr!(
                    "Conecte sua conta do GitHub para enviar e abrir pull requests. Um terminal vai \
                     mostrar um código: aperte Enter e cole-o no navegador.",
                    "Connect your GitHub account to push and open pull requests. A terminal will \
                     show a code: press Enter and paste it in the browser."
                ),
                "git-gh-connect",
                tr!("Conectar GitHub", "Connect GitHub"),
            ),
        };
        area = area.child(note(text.into(), theme.mut_)).child(
            div()
                .flex()
                .gap(px(6.))
                .child(
                    button(
                        "git-gh-check",
                        tr!("Verificar de novo", "Check again"),
                        false,
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.store.update(cx, |s, cx| {
                            s.refresh_git_flow();
                            cx.notify();
                        });
                    })),
                )
                .child(button(id, label, true, theme).on_click(cx.listener(
                    move |this, _, _, cx| match problem {
                        GhProblem::Missing => cx.open_url("https://cli.github.com"),
                        GhProblem::LoggedOut => this.store.update(cx, |s, cx| {
                            s.connect_github();
                            cx.notify();
                        }),
                    },
                ))),
        );
    }

    if steps == Steps::default() {
        return Some(area.into_any_element());
    }
    let mut row = div().flex().gap(px(6.));
    if steps.commit {
        row = row.child(
            button("git-commit", "Commit…", false, theme)
                .on_click(cx.listener(|this, _, window, cx| this.open_commit_form(window, cx))),
        );
    }
    if steps.push {
        row = row.child(
            button("git-push", "Push", !steps.commit, theme).on_click(run(GitAction::Push, cx)),
        );
    }
    if steps.create_pr {
        row = row.child(
            button("git-pr", tr!("Criar PR", "Create PR"), !steps.commit, theme)
                .on_click(run(GitAction::CreatePr, cx)),
        );
    }
    if let Some((number, _)) = steps.merge {
        row = row.child(
            button("git-merge", "Merge…", !steps.commit, theme).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.confirm_merge = Some(number);
                    cx.notify();
                },
            )),
        );
    }
    Some(area.child(row).into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flux_protocol::{FileChange, PullRequest};

    #[::core::prelude::v1::test]
    fn offers_only_the_next_possible_step() {
        let dirty = WorkspaceStatus {
            changes: vec![FileChange {
                path: "a".into(),
                status: "M".into(),
                unpushed: false,
            }],
            ..WorkspaceStatus::default()
        };
        let clean = WorkspaceStatus::default();
        let mut flow = GitFlow {
            branch: Some("feature".into()),
            default_branch: Some("main".into()),
            head: Some("abc".into()),
            has_remote: true,
            github: true,
            unpushed: 1,
            ahead: 1,
            ..GitFlow::default()
        };
        let first = steps(&dirty, &flow);
        assert!(first.commit && first.push && !first.create_pr && first.merge.is_none());

        (flow.unpushed, flow.published) = (0, true);
        let sent = steps(&clean, &flow);
        assert!(!sent.commit && !sent.push && sent.create_pr);

        flow.pr = Some(PullRequest {
            number: 3,
            url: String::new(),
            state: "OPEN".into(),
            head: "abc".into(),
            base: "main".into(),
            checks_failed: 0,
            checks_pending: 0,
            checks: Vec::new(),
        });
        let open = steps(&clean, &flow);
        assert_eq!(open.merge, Some((3, "abc".into())));
        assert!(!open.create_pr);

        flow.head = Some("def".into());
        flow.unpushed = 1;
        assert_eq!(steps(&clean, &flow).merge, None);

        flow.unpushed = 0;
        flow.head = Some("abc".into());
        flow.pr.as_mut().unwrap().state = "MERGED".into();
        assert_eq!(steps(&clean, &flow), Steps::default());
    }
}
