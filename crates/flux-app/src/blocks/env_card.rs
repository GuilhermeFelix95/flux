//! Onde a conversa trabalha: marcador sob a caixa de mensagem e o seletor que abre dele.

use flux_protocol::{AgentPlace, Workspace, tr, trf};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    components::{hover_action, icon, switch_track},
    motion,
    shell::Shell,
    theme::Theme,
};

const CARD_WIDTH: f32 = 326.0;
const BRANCH_ROW_HEIGHT: f32 = 30.0;
const BRANCH_LIST_HEIGHT: f32 = 160.0;

fn kind(workspace: &Workspace) -> &'static str {
    if workspace.is_worktree {
        "Worktree"
    } else {
        "Local"
    }
}

fn branch(workspace: &Workspace) -> &str {
    workspace
        .branch
        .as_deref()
        .unwrap_or(tr!("sem branch", "no branch"))
}

/// `None` fora de um repositório Git.
pub fn env_chip(
    workspace: &Workspace,
    agent: Option<&AgentPlace>,
    picker: Option<AnyElement>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Option<AnyElement> {
    if workspace.branch.is_none() && !workspace.is_worktree && agent.is_none() {
        return None;
    }
    // Com o agente em outra worktree, o selo mostra a branch e a pasta de lá.
    let (name, place) = match agent {
        Some(agent) => (
            agent.branch.clone(),
            agent.path.rsplit('/').next().unwrap_or_default().to_owned(),
        ),
        None => (branch(workspace).to_owned(), kind(workspace).to_string()),
    };
    let color = if workspace.is_worktree || agent.is_some() {
        theme.acc
    } else {
        theme.mut_
    };
    let chip = div()
        .id(SharedString::from(format!("env-chip-{}", workspace.id)))
        .debug_selector(|| "env-chip".to_owned())
        .flex()
        .items_center()
        .gap(px(5.))
        .px(px(7.))
        .py(px(3.))
        .rounded(px(crate::theme::radius::MD))
        .cursor_pointer()
        .text_size(px(11.))
        .text_color(rgb(color))
        .hover(|b| b.bg(rgb(theme.hover)))
        .child(icon("branch", 12., color))
        .child(div().max_w(px(280.)).truncate().child(name))
        .child(format!("· {place}"))
        .on_click(cx.listener(|this, _, _, cx| this.toggle_env_card(cx)));
    // Ícone alinhado ao texto da caixa de mensagem.
    // O seletor abre para cima, preso ao marcador e por cima da conversa.
    let picker = picker.map(|picker| {
        deferred(
            div()
                .absolute()
                .bottom(px(28.))
                .left(px(11.))
                .occlude()
                .shadow_lg()
                .rounded(px(crate::theme::radius::XL))
                .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_env_card(cx)))
                .child(picker),
        )
    });
    Some(
        div()
            .relative()
            .flex()
            .pt(px(4.))
            .pl(px(11.))
            .child(chip)
            .children(picker)
            .into_any_element(),
    )
}

/// Onde a conversa do card pode trabalhar.
pub struct BranchChoice {
    pub thread: String,
    /// Sem mensagem ainda: a pasta pode mudar.
    pub fresh: bool,
    /// Já está numa worktree.
    pub isolated: bool,
    /// Chave ligada na pasta do projeto, esperando a branch.
    pub picking: bool,
}

/// Locais do projeto da conversa, com o atual marcado.
#[allow(clippy::too_many_arguments)]
pub fn env_card(
    places: &[Workspace],
    branches: &[(String, Option<String>)],
    unborn: bool,
    current: &str,
    choice: &BranchChoice,
    changes: usize,
    anim: u64,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let project_id = places
        .first()
        .map(|w| w.project_id.clone())
        .unwrap_or_default();
    let header = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(14.))
        .py(px(10.))
        .child(icon("branch", 14., theme.acc))
        .child(
            div()
                .flex_1()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(tr!("Ambiente", "Environment")),
        )
        .child(
            div()
                .id("env-card-close")
                .flex()
                .items_center()
                .justify_center()
                .size(px(24.))
                .rounded(px(crate::theme::radius::MD))
                .cursor_pointer()
                .hover(|b| b.bg(rgb(theme.raise)))
                .child(icon("x", 12., theme.mut_))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_env_card(cx))),
        );
    let rows: Vec<AnyElement> = places
        .iter()
        .map(|place| {
            let id = place.id.clone();
            let here = place.id == current;
            let mut detail = kind(place).to_owned();
            if here && changes > 0 {
                detail.push_str(&trf!(" · {changes} não enviadas", " · {changes} unsent"));
            }
            div()
                .id(SharedString::from(format!("env-place-{id}")))
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .py(px(6.))
                .rounded(px(crate::theme::radius::LG))
                .when(here, |row| row.bg(rgb(theme.raise)))
                .when(!here, |row| {
                    row.cursor_pointer()
                        .hover(|b| b.bg(rgb(theme.hover)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_place(id.clone(), cx);
                        }))
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .child(branch(place).to_owned()),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(rgb(theme.mut_))
                                .child(detail),
                        ),
                )
                .when(here, |row| row.child(icon("check", 12., theme.acc)))
                .when(place.is_worktree, |row| {
                    let id = place.id.clone();
                    row.child(
                        hover_action(SharedString::from(format!("rm-wt-{id}")), theme, "trash")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.ask_remove_worktree(id.clone(), cx);
                            })),
                    )
                })
                .into_any_element()
        })
        .collect();
    // Só as linhas visíveis são montadas: o custo não cresce com o número de branches.
    // Repositório sem nenhum commit: ainda não há branch para listar.
    let first_commit = unborn.then(|| {
        div()
            .debug_selector(|| "env-first-commit".into())
            .px(px(14.))
            .pb(px(8.))
            .text_size(px(11.))
            .text_color(rgb(theme.mut_))
            .child(tr!(
                "Faça o primeiro commit para criar e trocar de branches.",
                "Make the first commit to create and switch branches."
            ))
    });
    let isolated = choice.isolated;
    let on = isolated || choice.picking;
    let worktree_switch = (choice.fresh && !unborn && !branches.is_empty()).then(|| {
        let thread = choice.thread.clone();
        div()
            .id("env-card-worktree")
            .debug_selector(|| "env-card-worktree".to_owned())
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .py(px(6.))
            .cursor_pointer()
            .hover(|b| b.bg(rgb(theme.hover)))
            .child(div().flex_1().text_size(px(12.)).child("Worktree"))
            .child(switch_track(theme, on))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_worktree(&thread, isolated, cx);
            }))
    });
    let hint = if !choice.fresh {
        Some(tr!(
            "A pasta desta conversa é fixa. Para outra branch, abra uma conversa nova e ligue Worktree.",
            "This chat's folder is fixed. For another branch, open a new chat and turn Worktree on."
        ))
    } else if !on {
        Some(tr!(
            "Ligue Worktree para escolher a branch desta conversa.",
            "Turn Worktree on to choose this chat's branch."
        ))
    } else {
        None
    };
    let hint = hint.filter(|_| !unborn).map(|text| {
        div()
            .px(px(14.))
            .pb(px(8.))
            .text_size(px(11.))
            .text_color(rgb(theme.mut_))
            .child(text)
    });
    let others = (choice.fresh && on && !branches.is_empty()).then(|| {
        let names = branches.to_vec();
        let project = project_id.clone();
        let thread = choice.thread.clone();
        let height = (names.len() as f32 * BRANCH_ROW_HEIGHT).min(BRANCH_LIST_HEIGHT);
        let list = uniform_list(
            "env-card-branches",
            names.len(),
            cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|index| branch_row(index, &thread, &project, &names[index].0, theme, cx))
                    .collect()
            }),
        )
        .h(px(height));
        div()
            .flex()
            .flex_col()
            .px(px(6.))
            .pb(px(6.))
            .child(
                div()
                    .px(px(8.))
                    .py(px(4.))
                    .text_size(px(10.5))
                    .text_color(rgb(theme.mut_))
                    .child(tr!("Branch desta conversa", "This chat's branch")),
            )
            .child(list)
    });
    let new_worktree = div()
        .id("env-card-new-worktree")
        .flex()
        .items_center()
        .justify_center()
        .h(px(30.))
        .rounded(px(crate::theme::radius::LG))
        .border_1()
        .border_color(rgb(theme.line))
        .cursor_pointer()
        .text_size(px(12.))
        .hover(|b| b.bg(rgb(theme.hover)))
        .child(tr!("Nova worktree", "New worktree"))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_worktree_modal(project_id.clone(), window, cx);
        }));

    div()
        .debug_selector(|| "env-card".to_owned())
        .flex()
        .flex_col()
        .flex_none()
        .w(px(CARD_WIDTH))
        .rounded(px(crate::theme::radius::XL))
        .bg(rgb(theme.pane))
        .border_1()
        .border_color(rgb(theme.focus))
        .child(header)
        .child(div().h(px(1.)).w_full().bg(rgb(theme.line)))
        .child(
            div()
                .id("env-card-places")
                .max_h(px(220.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(1.))
                .p(px(6.))
                .children(rows),
        )
        .children(first_commit)
        .children(worktree_switch)
        .children(hint)
        .children(others)
        .child(div().px(px(10.)).pb(px(10.)).child(new_worktree))
        // Sobe do marcador ao abrir, curto para não parecer espera.
        .relative()
        .with_animation(
            ("env-card-open", anim),
            motion::anim(motion::CLOSE_MS),
            |card, delta| card.top(px(8. * (1. - delta))).opacity(delta),
        )
        .into_any_element()
}

fn branch_row(
    index: usize,
    thread_id: &str,
    project_id: &str,
    name: &str,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let (thread, project, name) = (thread_id.to_owned(), project_id.to_owned(), name.to_owned());
    div()
        .id(("env-branch", index))
        .debug_selector(move || format!("env-branch-{index}"))
        .flex()
        .items_center()
        .gap(px(8.))
        .w_full()
        .h(px(BRANCH_ROW_HEIGHT))
        .px(px(8.))
        .rounded(px(crate::theme::radius::LG))
        .cursor_pointer()
        .hover(|b| b.bg(rgb(theme.hover)))
        .child(icon("branch", 11., theme.mut_))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(12.))
                .child(name.clone()),
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.choose_branch(&thread, &project, name.clone(), cx);
        }))
        .into_any_element()
}
