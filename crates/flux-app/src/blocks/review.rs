//! Painel lateral direito de Review: Alterações (Git status + Diff) e Arquivos (leitura segura).

use std::time::Duration;

use flux_protocol::{FileContent, WorkspaceStatus};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    components::{icon, icon_button},
    shell::Shell,
    theme::{MONO_FONT, MONO_SIZE, Theme},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ReviewTab {
    Changes,
    Files,
}

#[allow(clippy::too_many_arguments)]
pub fn review_drawer(
    tab: ReviewTab,
    status: &WorkspaceStatus,
    diff: Option<&str>,
    diff_path: Option<&str>,
    files: &[String],
    file_content: Option<&FileContent>,
    file_search: &Entity<InputState>,
    review_anim: u64,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let changes_count = status.changes.len();
    let tab_btn = |id: &'static str, target: ReviewTab, label: String| {
        let active = tab == target;
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(5.))
            .h(px(26.))
            .px(px(10.))
            .rounded(px(6.))
            .cursor_pointer()
            .text_size(px(12.))
            .bg(rgb(if active { theme.raise } else { theme.pane }))
            .text_color(rgb(if active { theme.fg } else { theme.mut_ }))
            .font_weight(if active {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .hover(|b| b.bg(rgb(theme.hover)).text_color(rgb(theme.fg)))
            .active(|b| b.opacity(0.75))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_review_tab(target, cx);
            }))
            .child(label)
    };

    let changes_label = if changes_count > 0 {
        format!("Alterações ({changes_count})")
    } else {
        "Alterações".into()
    };
    let changes_btn = tab_btn("rev-changes", ReviewTab::Changes, changes_label);
    let files_btn = tab_btn("rev-files", ReviewTab::Files, "Arquivos".into());

    let body: AnyElement = match tab {
        ReviewTab::Changes => changes_view(status, diff, diff_path, theme, cx).into_any_element(),
        ReviewTab::Files => {
            files_view(files, file_content, file_search, theme, cx).into_any_element()
        }
    };

    let branch_pill = status.branch.as_ref().map(|b| {
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(7.))
            .py(px(2.))
            .rounded(px(5.))
            .bg(rgb(theme.hover))
            .text_size(px(11.))
            .text_color(rgb(theme.mut_))
            .child(icon("branch", 11., theme.acc))
            .child(b.clone())
    });

    div()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(380.))
        .h_full()
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(theme.line))
        .bg(rgb(theme.pane))
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .h(px(42.))
                .px_3()
                .border_b_1()
                .border_color(rgb(theme.line))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(changes_btn)
                        .child(files_btn),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .child(
                            div()
                                .id("rev-refresh")
                                .px(px(7.))
                                .py(px(3.))
                                .rounded(px(6.))
                                .text_size(px(11.))
                                .text_color(rgb(theme.mut_))
                                .cursor_pointer()
                                .hover(|b| b.bg(rgb(theme.hover)).text_color(rgb(theme.fg)))
                                .active(|b| b.opacity(0.75))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.store.update(cx, |s, _| s.refresh_review());
                                }))
                                .child("Atualizar"),
                        )
                        .child(
                            icon_button("rev-close", theme, "x", "Fechar painel  Ctrl+B").on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.toggle_review(cx);
                                }),
                            ),
                        ),
                ),
        )
        .when(branch_pill.is_some(), |el| {
            el.child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .px_3()
                    .py(px(6.))
                    .border_b_1()
                    .border_color(rgb(theme.line))
                    .children(branch_pill),
            )
        })
        .child(body)
        .with_animation(
            SharedString::from(format!("review-drawer-{review_anim}")),
            Animation::new(Duration::from_millis(200)).with_easing(ease_out_quint()),
            |el, delta| el.opacity(delta).w(px(300. + 80. * delta)),
        )
        .into_any_element()
}

fn changes_view(
    status: &WorkspaceStatus,
    diff: Option<&str>,
    diff_path: Option<&str>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> impl IntoElement {
    let all_active = diff_path.is_none();
    let all_row = div()
        .id("diff-all")
        .flex()
        .items_center()
        .justify_between()
        .px_2()
        .py(px(5.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(px(11.5))
        .bg(rgb(if all_active { theme.raise } else { theme.pane }))
        .text_color(rgb(if all_active { theme.fg } else { theme.mut_ }))
        .hover(|b| b.bg(rgb(theme.hover)).text_color(rgb(theme.fg)))
        .active(|b| b.opacity(0.75))
        .on_click(cx.listener(|this, _, _, cx| {
            this.store.update(cx, |s, _| s.select_diff_file(None));
        }))
        .child("Todas as alterações");

    let file_rows: Vec<_> = status
        .changes
        .iter()
        .enumerate()
        .map(|(idx, ch)| {
            let active = diff_path == Some(ch.path.as_str());
            let path = ch.path.clone();
            let badge_color = match ch.status.as_str() {
                "A" | "?" => theme.ok,
                "D" => theme.bad,
                "R" => theme.acc,
                _ => theme.warn,
            };
            div()
                .id(SharedString::from(format!("chg-{idx}")))
                .flex()
                .items_center()
                .gap(px(6.))
                .px_2()
                .py(px(4.))
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(11.5))
                .bg(rgb(if active { theme.raise } else { theme.pane }))
                .text_color(rgb(if active { theme.fg } else { theme.mut_ }))
                .hover(|b| b.bg(rgb(theme.hover)).text_color(rgb(theme.fg)))
                .active(|b| b.opacity(0.75))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.store
                        .update(cx, |s, _| s.select_diff_file(Some(path.clone())));
                }))
                .child(
                    div()
                        .flex_none()
                        .w(px(14.))
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(badge_color))
                        .child(ch.status.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(ch.path.clone()),
                )
        })
        .collect();

    let patch_text = diff.unwrap_or_default();
    let diff_lines: Vec<_> = patch_text
        .lines()
        .take(800)
        .map(|line| {
            let color = if line.starts_with("+++") || line.starts_with("---") {
                theme.mut_
            } else if line.starts_with('+') {
                theme.ok
            } else if line.starts_with('-') {
                theme.bad
            } else if line.starts_with("@@") {
                theme.acc
            } else {
                theme.fg
            };
            div()
                .font_family(MONO_FONT)
                .text_size(px(MONO_SIZE - 1.))
                .text_color(rgb(color))
                .whitespace_nowrap()
                .child(line.to_owned())
        })
        .collect();

    let has_diff = !diff_lines.is_empty();

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(
            div()
                .id("rev-changes-list")
                .flex()
                .flex_col()
                .flex_none()
                .max_h(px(180.))
                .overflow_y_scroll()
                .p_2()
                .gap(px(2.))
                .border_b_1()
                .border_color(rgb(theme.line))
                .when(!status.changes.is_empty(), |box_| {
                    box_.child(all_row).children(file_rows)
                })
                .when(status.changes.is_empty(), |box_| {
                    box_.child(
                        div()
                            .p_2()
                            .text_size(px(12.))
                            .text_color(rgb(theme.mut_))
                            .child("Nenhuma alteração pendente no workspace."),
                    )
                }),
        )
        .child(
            div()
                .id("rev-diff-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_3()
                .when(has_diff, |box_| {
                    box_.child(div().flex().flex_col().gap(px(1.)).children(diff_lines))
                })
                .when(!has_diff, |box_| {
                    box_.child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(theme.mut_))
                            .child("Sem diff para exibir."),
                    )
                }),
        )
}

fn files_view(
    files: &[String],
    file_content: Option<&FileContent>,
    file_search: &Entity<InputState>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> impl IntoElement {
    let query = file_search.read(cx).value().trim().to_lowercase();
    let selected_path = file_content.map(|f| f.path.as_str());

    let list_rows: Vec<_> = files
        .iter()
        .filter(|f| query.is_empty() || f.to_lowercase().contains(&query))
        .take(200)
        .enumerate()
        .map(|(idx, rel)| {
            let active = selected_path == Some(rel.as_str());
            let path = rel.clone();
            div()
                .id(SharedString::from(format!("ws-file-{idx}")))
                .flex()
                .items_center()
                .gap(px(6.))
                .px_2()
                .py(px(4.))
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(11.5))
                .bg(rgb(if active { theme.raise } else { theme.pane }))
                .text_color(rgb(if active { theme.fg } else { theme.mut_ }))
                .hover(|b| b.bg(rgb(theme.hover)).text_color(rgb(theme.fg)))
                .active(|b| b.opacity(0.75))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.store.update(cx, |s, _| s.open_file(path.clone()));
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(rel.clone()),
                )
        })
        .collect();

    let preview: AnyElement = match file_content {
        Some(fc) if fc.binary => div()
            .p_3()
            .text_size(px(12.))
            .text_color(rgb(theme.mut_))
            .child(format!("{} (arquivo binário)", fc.path))
            .into_any_element(),
        Some(fc) => {
            let lines: Vec<_> = fc
                .content
                .lines()
                .take(800)
                .enumerate()
                .map(|(i, line)| {
                    div()
                        .flex()
                        .gap_2()
                        .font_family(MONO_FONT)
                        .text_size(px(MONO_SIZE - 1.))
                        .child(
                            div()
                                .flex_none()
                                .w(px(28.))
                                .text_right()
                                .text_color(rgb(theme.mut_))
                                .child(format!("{}", i + 1)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .whitespace_nowrap()
                                .text_color(rgb(theme.fg))
                                .child(line.to_owned()),
                        )
                })
                .collect();
            div()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .pb_2()
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.acc))
                        .child(if fc.truncated {
                            format!("{} (truncado em 512 KiB)", fc.path)
                        } else {
                            fc.path.clone()
                        }),
                )
                .children(lines)
                .into_any_element()
        }
        None => div()
            .text_size(px(12.))
            .text_color(rgb(theme.mut_))
            .child("Selecione um arquivo acima para visualizar.")
            .into_any_element(),
    };

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(
            div()
                .flex_none()
                .p_2()
                .border_b_1()
                .border_color(rgb(theme.line))
                .child(
                    div()
                        .px_2()
                        .py(px(2.))
                        .rounded(px(7.))
                        .bg(rgb(theme.hover))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .child(Input::new(file_search).appearance(false)),
                ),
        )
        .child(
            div()
                .id("rev-files-list")
                .flex()
                .flex_col()
                .flex_none()
                .h(px(190.))
                .overflow_y_scroll()
                .p_2()
                .gap(px(1.))
                .border_b_1()
                .border_color(rgb(theme.line))
                .children(list_rows),
        )
        .child(
            div()
                .id("rev-file-preview")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_3()
                .child(preview),
        )
}
