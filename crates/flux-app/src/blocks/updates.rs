//! Seção "Atualizações" das configurações e o aviso de versão nova.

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
    div()
        .id(id)
        .debug_selector(move || selector.to_string())
        .flex()
        .flex_none()
        .items_center()
        .h(px(30.))
        .px(px(12.))
        .rounded(px(9.))
        .cursor_pointer()
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .border_1()
        .border_color(rgb(if primary { theme.acc } else { theme.focus }))
        .bg(rgb(if primary { theme.acc } else { theme.raise }))
        .text_color(rgb(if primary { theme.bg } else { theme.fg }))
        .hover(|b| b.opacity(0.9))
        .active(|b| b.opacity(0.75))
        .child(label.to_owned())
}

fn muted(text: impl Into<SharedString>, theme: Theme) -> Div {
    div()
        .text_size(px(11.5))
        .text_color(rgb(theme.mut_))
        .child(text.into())
}

fn card(theme: Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .p(px(14.))
        .rounded(px(12.))
        .border_1()
        .border_color(rgb(theme.line))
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
            "Baixar .deb",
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
            card.child(format!("Baixando {version}… {percent}%"))
                .child(
                    div().h(px(5.)).rounded_full().bg(rgb(theme.line)).child(
                        div()
                            .h_full()
                            .rounded_full()
                            .bg(rgb(theme.acc))
                            .w(relative(f32::from(*percent) / 100.)),
                    ),
                )
                .child(
                    div().flex().justify_end().child(
                        button("cancel-download", "Cancelar", false, theme)
                            .on_click(move |_, _, cx| target.update(cx, |u, cx| u.cancel(cx))),
                    ),
                )
        }
        Task::Installing => card.child("Instalando…").child(muted(
            "O sistema pede sua senha. Se cancelar, nada muda.",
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
            card.child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
                "Versão {version} instalada. Reiniciar para concluir?"
            )))
            .child(div().text_color(rgb(theme.warn)).child(format!(
                "Em execução e que serão encerrados: {agents} agente(s), {terminals} terminal(is)."
            )))
            .child(muted("Conversas e projetos são mantidos.", theme))
            .when(unsaved, |card| {
                card.child(muted(
                    "Há arquivo não salvo. Salve ou descarte antes de reiniciar.",
                    theme,
                ))
            })
            .when(!unsaved, |card| {
                card.child(
                    div().flex().justify_end().child(
                        button("restart-app", "Reiniciar agora", true, theme)
                            .on_click(cx.listener(|this, _, _, cx| this.restart_for_update(cx))),
                    ),
                )
            })
        }
        Task::Saved(path) => card
            .child("Download concluído e conferido.")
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
        "Verificando…".to_owned()
    } else {
        match state.checked_at {
            Some(at) => match at.elapsed().as_secs() / 60 {
                0 => "Versão instalada · verificado agora".to_owned(),
                minutes => format!("Versão instalada · verificado há {minutes} min"),
            },
            None => "Versão instalada".to_owned(),
        }
    };
    let check = updater.clone();
    let header = div()
        .flex()
        .items_center()
        .gap_3()
        .child(title_row(format!("Flux {CURRENT}"), status, theme))
        .child(
            button("check-updates", "Verificar atualização", false, theme)
                .on_click(move |_, _, cx| check.update(cx, |u, cx| u.check(false, cx))),
        );

    let found = match state.available() {
        Some(release) => {
            let install = (state.can_install && !state.busy()).then(|| {
                let (version, target) = (release.version.clone(), updater.clone());
                button("install-update", "Instalar e reiniciar", true, theme).on_click(
                    move |_, _, cx| target.update(cx, |u, cx| u.download(&version, true, cx)),
                )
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
                                format!("Flux {} disponível", release.version),
                                format!("{} · {size:.0} MB", release.date),
                                theme,
                            ))
                            .children(install),
                    )
                    .child(muted(summary(&release.notes), theme))
                    .when(!state.can_install, |card| {
                        card.child(muted(
                            "Este build não foi instalado pelo pacote: instalar fica desativado.",
                            theme,
                        ))
                    })
                    .child(
                        div()
                            .id("release-notes")
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .underline()
                            .child("Ver notas no GitHub")
                            .on_click(move |_, _, cx| cx.open_url(&page)),
                    )
            })
        }
        None => (state.checked_at.is_some() && !state.checking).then(|| {
            card(theme).child(
                div()
                    .text_color(rgb(theme.ok))
                    .child("✓ Você está na versão mais recente."),
            )
        }),
    };

    let error = state.check_error.clone().map(|error| {
        card(theme)
            .child(
                div()
                    .text_color(rgb(theme.bad))
                    .child("Não foi possível verificar."),
            )
            .child(muted(error, theme))
    });

    let rows: Vec<_> = state
        .releases
        .iter()
        .map(|release| {
            let tag = if release.version == CURRENT {
                " · instalada"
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
        .children(task)
        .children(error)
        .children(found)
        .when(!rows.is_empty(), |section| {
            section
                .child(muted("Todas as versões", theme))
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
                format!("Flux {version} disponível"),
                format!("Você está na {CURRENT}."),
                theme,
            ))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(button("update-later", "Depois", false, theme).on_click(
                        move |_, _, cx| {
                            later.update(cx, |u, cx| {
                                u.notice = false;
                                cx.notify();
                            })
                        },
                    ))
                    .child(
                        button("update-open", "Ver atualização", true, theme)
                            .on_click(cx.listener(|this, _, _, cx| this.open_updates(cx))),
                    ),
            ),
    )
}
