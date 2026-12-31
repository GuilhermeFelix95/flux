//! Seção "Atualizações" das configurações e o aviso de versão nova.

use crate::components::{self, ButtonKind, card};
use flux_protocol::{tr, trf};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    shell::Shell,
    state::Store,
    theme::Theme,
    update::{CURRENT, Release, Task, Updater},
};

fn button(id: impl Into<SharedString>, label: &str, primary: bool, theme: Theme) -> Stateful<Div> {
    let id: SharedString = id.into();
    let selector = id.clone();
    let kind = if primary {
        ButtonKind::Primary
    } else {
        ButtonKind::Secondary
    };
    components::button(id, theme, kind, label.to_owned())
        .debug_selector(move || selector.to_string())
}

fn muted(text: impl Into<SharedString>, theme: Theme) -> Div {
    div()
        .text_size(px(11.5))
        .text_color(rgb(theme.mut_))
        .child(text.into())
}

fn title_row(title: impl IntoElement, detail: impl Into<SharedString>, theme: Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
        .child(muted(detail, theme))
}

/// Primeiras linhas das notas, sem a marcação do markdown.
fn summary(notes: &str) -> String {
    notes
        .lines()
        .map(|line| line.trim().trim_start_matches('#').trim().replace("**", ""))
        .filter(|line| !line.is_empty())
        .map(|line| match line.strip_prefix("- ") {
            Some(item) => format!("• {item}"),
            None => line,
        })
        .take(6)
        .collect::<Vec<_>>()
        .join("\n")
}

fn download_button(
    release: &Release,
    updater: &Entity<Updater>,
    theme: Theme,
) -> Option<Stateful<Div>> {
    release.package.as_ref()?;
    let (version, target) = (release.version.clone(), updater.clone());
    Some(
        button(
            format!("download-{}", release.version),
            tr!("Baixar .deb", "Download .deb"),
            false,
            theme,
        )
        .on_click(move |_, _, cx| target.update(cx, |u, cx| u.download(&version, false, cx))),
    )
}

/// Estado do download ou da instalação em andamento.
fn task_card(
    updater: &Entity<Updater>,
    store: &Entity<Store>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Option<Div> {
    let card = card(theme);
    Some(match &updater.read(cx).task {
        Task::Idle => return None,
        Task::Downloading { version, percent } => {
            let target = updater.clone();
            card.child(trf!(
                "Baixando {}… {}%",
                "Downloading {}… {}%",
                version,
                percent
            ))
            .child(
                div().h(px(5.)).rounded_full().bg(rgb(theme.line)).child(
                    div()
                        .h_full()
                        .rounded_full()
                        .bg(rgb(theme.fg))
                        .w(relative(f32::from(*percent) / 100.)),
                ),
            )
            .child(
                div().flex().justify_end().child(
                    button("cancel-download", tr!("Cancelar", "Cancel"), false, theme)
                        .on_click(move |_, _, cx| target.update(cx, |u, cx| u.cancel(cx))),
                ),
            )
        }
        Task::Installing => card.child(tr!("Instalando…", "Installing…")).child(muted(
            tr!(
                "O sistema pede sua senha. Se cancelar, nada muda.",
                "The system asks for your password. If you cancel, nothing changes."
            ),
            theme,
        )),
        Task::Installed { version } => {
            let store = store.read(cx);
            let agents = store
                .threads
                .iter()
                .filter(|t| {
                    matches!(
                        t.state,
                        flux_protocol::AgentState::Working
                            | flux_protocol::AgentState::WaitingApproval
                    )
                })
                .count();
            let terminals = store
                .terminals
                .iter()
                .filter(|t| t.exit_code.is_none())
                .count();
            let unsaved = store.has_unsaved_drafts();
            card.child(div().font_weight(FontWeight::SEMIBOLD).child(trf!(
                "Versão {} instalada. Reiniciar para concluir?",
                "Version {} installed. Restart to finish?",
                version
            )))
            .child(div().text_color(rgb(theme.warn)).child(trf!(
                "Em execução e que serão encerrados: {} agente(s), {} terminal(is).",
                "Running and will be closed: {} agent(s), {} terminal(s).",
                agents,
                terminals
            )))
            .child(muted(
                tr!(
                    "Conversas e projetos são mantidos.",
                    "Chats and projects are kept."
                ),
                theme,
            ))
            .when(unsaved, |card| {
                card.child(muted(
                    tr!(
                        "Há arquivo não salvo. Salve ou descarte antes de reiniciar.",
                        "There is an unsaved file. Save or discard it before restarting."
                    ),
                    theme,
                ))
            })
            .when(!unsaved, |card| {
                card.child(
                    div().flex().justify_end().child(
                        button(
                            "restart-app",
                            tr!("Reiniciar agora", "Restart now"),
                            true,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.restart_for_update(cx))),
                    ),
                )
            })
        }
        Task::Saved(path) => card
            .child(tr!(
                "Download concluído e conferido.",
                "Download complete and verified."
            ))
            .child(muted(path.display().to_string(), theme)),
        Task::Failed(error) => card.child(div().text_color(rgb(theme.bad)).child(error.clone())),
    })
}

pub fn updates_section(
    updater: &Entity<Updater>,
    store: &Entity<Store>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> impl IntoElement {
    let task = task_card(updater, store, theme, cx);
    let state = updater.read(cx);
    let status = if state.checking {
        tr!("Verificando…", "Checking…").to_owned()
    } else {
        match state.checked_at {
            Some(at) => match at.elapsed().as_secs() / 60 {
                0 => tr!(
                    "Versão instalada · verificado agora",
                    "Installed version · checked just now"
                )
                .to_owned(),
                minutes => trf!(
                    "Versão instalada · verificado há {} min",
                    "Installed version · checked {} min ago",
                    minutes
                ),
            },
            None => tr!("Versão instalada", "Installed version").to_owned(),
        }
    };
    let check = updater.clone();
    let header = div()
        .flex()
        .items_center()
        .gap_3()
        .child(title_row(format!("Flux {CURRENT}"), status, theme))
        .child(
            button(
                "check-updates",
                tr!("Verificar atualização", "Check for updates"),
                false,
                theme,
            )
            .on_click(move |_, _, cx| check.update(cx, |u, cx| u.check(false, cx))),
        );

    let beta = state.beta;
    let channel = |id: &'static str, label: &'static str, value: bool| {
        button(id, label, beta == value, theme)
            .on_click(cx.listener(move |this, _, _, cx| this.set_update_channel(value, cx)))
    };
    let channels = card(theme)
        .child(div().font_weight(FontWeight::SEMIBOLD).child(tr!(
            "Canal de atualização",
            "Update channel"
        )))
        .child(
            div()
                .flex()
                .gap_2()
                .child(channel("channel-stable", tr!("Estável", "Stable"), false))
                .child(channel("channel-beta", "Beta", true)),
        )
        .child(muted(
            if beta {
                tr!(
                    "Recebe as novidades antes, ainda experimentais.",
                    "Gets new features earlier, while still experimental."
                )
            } else if CURRENT.contains('-') {
                tr!(
                    "A versão instalada é beta: você passa para a estável quando sair uma mais nova.",
                    "The installed version is a beta: you move to stable when a newer one is out."
                )
            } else {
                tr!(
                    "Só versões testadas. Voltar do beta não instala uma versão anterior.",
                    "Tested versions only. Leaving beta does not install an older version."
                )
            },
            theme,
        ));

    let found = match state.available() {
        Some(release) => {
            let install = (state.can_install && !state.busy()).then(|| {
                let (version, target) = (release.version.clone(), updater.clone());
                button(
                    "install-update",
                    tr!("Instalar e reiniciar", "Install and restart"),
                    true,
                    theme,
                )
                .on_click(move |_, _, cx| target.update(cx, |u, cx| u.download(&version, true, cx)))
            });
            let size = release.package.as_ref().map_or(0, |p| p.size) as f64 / 1_048_576.;
            let page = release.page.clone();
            let installed =
                matches!(&state.task, Task::Installed { version } if *version == release.version);
            (!installed).then(|| {
                card(theme)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(title_row(
                                trf!(
                                    "Flux {} disponível",
                                    "Flux {} available",
                                    release.version
                                ),
                                format!("{} · {size:.0} MB", release.date),
                                theme,
                            ))
                            .children(install),
                    )
                    .child(muted(summary(&release.notes), theme))
                    .when(!state.can_install, |card| {
                        card.child(muted(
                            tr!(
                                "Este build não foi instalado pelo pacote: instalar fica desativado.",
                                "This build was not installed from the package: installing is disabled."
                            ),
                            theme,
                        ))
                    })
                    .child(
                        div()
                            .id("release-notes")
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .underline()
                            .child(tr!("Ver notas no GitHub", "View notes on GitHub"))
                            .on_click(move |_, _, cx| cx.open_url(&page)),
                    )
            })
        }
        None => (state.checked_at.is_some() && !state.checking).then(|| {
            card(theme).child(div().text_color(rgb(theme.ok)).child(tr!(
                "✓ Você está na versão mais recente.",
                "✓ You're on the latest version."
            )))
        }),
    };

    let error = state.check_error.clone().map(|error| {
        card(theme)
            .child(
                div()
                    .text_color(rgb(theme.bad))
                    .child(tr!("Não foi possível verificar.", "Could not check.")),
            )
            .child(muted(error, theme))
    });

    let rows: Vec<_> = state
        .releases
        .iter()
        .filter(|release| beta || !release.is_beta() || release.version == CURRENT)
        .map(|release| {
            let tag = if release.version == CURRENT {
                tr!(" · instalada", " · installed")
            } else if release.prerelease {
                " · beta"
            } else {
                ""
            };
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(div().flex_1().child(format!("{}{tag}", release.version)))
                .children(
                    (!state.busy())
                        .then(|| download_button(release, updater, theme))
                        .flatten(),
                )
        })
        .collect();

    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(header)
        .child(channels)
        .children(task)
        .children(error)
        .children(found)
        .when(!rows.is_empty(), |section| {
            section
                .child(muted(tr!("Todas as versões", "All versions"), theme))
                .children(rows)
        })
}

/// Cartão no canto, mostrado quando a verificação ao abrir acha uma versão nova.
pub fn update_notice(
    updater: &Entity<Updater>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Option<impl IntoElement + use<>> {
    let state = updater.read(cx);
    if !state.notice {
        return None;
    }
    let version = state.available()?.version.clone();
    let later = updater.clone();
    Some(
        card(theme)
            .id("update-notice")
            .absolute()
            .right(px(16.))
            .bottom(px(16.))
            .w(px(320.))
            .bg(rgb(theme.raise))
            .occlude()
            .child(title_row(
                trf!("Flux {} disponível", "Flux {} available", version),
                trf!("Você está na {}.", "You're on {}.", CURRENT),
                theme,
            ))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        button("update-later", tr!("Depois", "Later"), false, theme).on_click(
                            move |_, _, cx| {
                                later.update(cx, |u, cx| {
                                    u.notice = false;
                                    cx.notify();
                                })
                            },
                        ),
                    )
                    .child(
                        button(
                            "update-open",
                            tr!("Ver atualização", "View update"),
                            true,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.open_updates(cx))),
                    ),
            ),
    )
}
