//! Onde a conversa trabalha: marcador sob a caixa de mensagem e card "Ambiente".

use flux_protocol::Workspace;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{components::icon, shell::Shell, theme::Theme};

const CARD_WIDTH: f32 = 326.0;

fn kind(workspace: &Workspace) -> &'static str {
    if workspace.is_worktree {
        "Worktree"
    } else {
        "Local"
    }
}

fn branch(workspace: &Workspace) -> &str {
    workspace.branch.as_deref().unwrap_or("sem branch")
}

/// `None` fora de um repositório Git.
pub fn env_chip(
    workspace: &Workspace,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Option<AnyElement> {
    if workspace.branch.is_none() && !workspace.is_worktree {
        return None;
    }
    let color = if workspace.is_worktree {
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
        .rounded(px(7.))
        .cursor_pointer()
        .text_size(px(11.))
        .text_color(rgb(color))
        .hover(|b| b.bg(rgb(theme.hover)))
        .child(icon("branch", 12., color))
        .child(
            div()
                .max_w(px(280.))
                .truncate()
                .child(branch(workspace).to_owned()),
        )
        .child(format!("· {}", kind(workspace)))
        .on_click(cx.listener(|this, _, _, cx| this.toggle_env_card(cx)));
    Some(div().flex().pt(px(4.)).child(chip).into_any_element())
}

/// Locais do projeto da conversa, com o atual marcado.
pub fn env_card(
    places: &[Workspace],
    branches: &[String],
    current: &str,
    changes: usize,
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
                .child("Ambiente"),
        )
        .child(
            div()
                .id("env-card-close")
                .flex()
                .items_center()
                .justify_center()
                .size(px(24.))
                .rounded(px(7.))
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
                detail.push_str(&format!(" · {changes} não enviadas"));
            }
            div()
                .id(SharedString::from(format!("env-place-{id}")))
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .py(px(6.))
                .rounded(px(9.))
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
                .into_any_element()
        })
        .collect();
    let others: Vec<AnyElement> = branches
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let (project, name) = (project_id.clone(), name.clone());
            div()
                .id(("env-branch", index))
                .debug_selector(move || format!("env-branch-{index}"))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .py(px(6.))
                .rounded(px(9.))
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
                    this.open_branch(project.clone(), name.clone(), cx);
                }))
                .into_any_element()
        })
        .collect();
    let others = (!others.is_empty()).then(|| {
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
                    .child("Outras branches · abrem em uma worktree"),
            )
            .child(
                div()
                    .id("env-card-branches")
                    .max_h(px(160.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(others),
            )
    });
    let new_worktree = div()
        .id("env-card-new-worktree")
        .flex()
        .items_center()
        .justify_center()
        .h(px(30.))
        .rounded(px(9.))
        .border_1()
        .border_color(rgb(theme.line))
        .cursor_pointer()
        .text_size(px(12.))
        .hover(|b| b.bg(rgb(theme.hover)))
        .child("Nova worktree")
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_worktree_modal(project_id.clone(), window, cx);
        }));

    div()
        .debug_selector(|| "env-card".to_owned())
        .flex()
        .flex_col()
        .flex_none()
        .w(px(CARD_WIDTH))
        .rounded(px(15.))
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
        .children(others)
        .child(div().px(px(10.)).pb(px(10.)).child(new_worktree))
        .into_any_element()
}
