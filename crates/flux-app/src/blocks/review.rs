//! Painel lateral direito de Review: Alterações (Diff estruturado com gutter) e Arquivos.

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

/// Divide `a/b/file.rs` em `("file.rs", Some("a/b"))`.
fn split_path(path: &str) -> (&str, Option<&str>) {
    match path.rsplit_once('/') {
        Some((dir, file)) => (file, Some(dir)),
        None => (path, None),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffRow {
    FileHeader {
        path: String,
        added: usize,
        removed: usize,
    },
    Hunk(String),
    Line {
        kind: DiffKind,
        line_no: Option<u32>,
        text: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffKind {
    Add,
    Del,
    Context,
}

/// Transforma um unified diff cru do Git em linhas estruturadas sem ruído (`index`, `new file mode`, `---`/`+++`).
pub fn parse_unified_diff(patch: &str) -> Vec<DiffRow> {
    let mut rows = Vec::new();
    let mut current_file: Option<usize> = None;
    let mut old_line: u32 = 0;
    let mut new_line: u32 = 0;

    for raw in patch.lines() {
        if let Some(rest) = raw.strip_prefix("diff --git ") {
            let path = rest
                .split_once(" b/")
                .map(|(_, b)| b.to_owned())
                .unwrap_or_else(|| rest.to_owned());
            current_file = Some(rows.len());
            rows.push(DiffRow::FileHeader {
                path,
                added: 0,
                removed: 0,
            });
            continue;
        }
        if raw.starts_with("index ")
            || raw.starts_with("new file mode")
            || raw.starts_with("deleted file mode")
            || raw.starts_with("old mode")
            || raw.starts_with("new mode")
            || raw.starts_with("similarity index")
            || raw.starts_with("rename from")
            || raw.starts_with("rename to")
            || raw.starts_with("--- ")
            || raw.starts_with("+++ ")
            || raw.starts_with("\\ No newline")
        {
            continue;
        }
        if raw.starts_with("Binary files ") {
            rows.push(DiffRow::Hunk("Arquivo binário alterado".into()));
            continue;
        }
        if raw.starts_with("@@ ") {
            if let Some((old_start, new_start)) = parse_hunk_starts(raw) {
                old_line = old_start;
                new_line = new_start;
                let label = raw
                    .split("@@")
                    .nth(2)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|ctx| format!("L{new_start} · {ctx}"))
                    .unwrap_or_else(|| format!("Linha {new_start}"));
                rows.push(DiffRow::Hunk(label));
            }
            continue;
        }
        if let Some(text) = raw.strip_prefix('+') {
            if let Some(idx) = current_file
                && let Some(DiffRow::FileHeader { added, .. }) = rows.get_mut(idx)
            {
                *added += 1;
            }
            let n = new_line;
            new_line = new_line.saturating_add(1);
            rows.push(DiffRow::Line {
                kind: DiffKind::Add,
                line_no: Some(n),
                text: text.to_owned(),
            });
        } else if let Some(text) = raw.strip_prefix('-') {
            if let Some(idx) = current_file
                && let Some(DiffRow::FileHeader { removed, .. }) = rows.get_mut(idx)
            {
                *removed += 1;
            }
            let n = old_line;
            old_line = old_line.saturating_add(1);
            rows.push(DiffRow::Line {
                kind: DiffKind::Del,
                line_no: Some(n),
                text: text.to_owned(),
            });
        } else if let Some(text) = raw.strip_prefix(' ') {
            let n = new_line;
            old_line = old_line.saturating_add(1);
            new_line = new_line.saturating_add(1);
            rows.push(DiffRow::Line {
                kind: DiffKind::Context,
                line_no: Some(n),
                text: text.to_owned(),
            });
        }
    }
    rows
}

fn parse_hunk_starts(header: &str) -> Option<(u32, u32)> {
    let range = header.split("@@").nth(1)?.trim();
    let mut parts = range.split_whitespace();
    let old_part = parts.next()?.strip_prefix('-')?;
    let new_part = parts.next()?.strip_prefix('+')?;
    let old_start = old_part.split(',').next()?.parse().ok()?;
    let new_start = new_part.split(',').next()?.parse().ok()?;
    Some((old_start, new_start))
}

#[allow(clippy::too_many_arguments)]
pub fn review_drawer(
    tab: ReviewTab,
    status: &WorkspaceStatus,
    diff_rows: &[DiffRow],
    diff_path: Option<&str>,
    files: &[String],
    file_content: Option<&FileContent>,
    file_search: &Entity<InputState>,
    resizing: bool,
    review_anim: u64,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let changes_count = status.changes.len();

    let seg_btn =
        |id: &'static str, target: ReviewTab, label: &'static str, badge: Option<usize>| {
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
                .bg(rgb(if active { theme.raise } else { theme.hover }))
                .text_color(rgb(if active { theme.fg } else { theme.mut_ }))
                .font_weight(if active {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .hover(|b| b.text_color(rgb(theme.fg)))
                .active(|b| b.opacity(0.75))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_review_tab(target, cx);
                }))
                .child(label)
                .children(badge.filter(|n| *n > 0).map(|n| {
                    div()
                        .px(px(5.))
                        .py(px(0.5))
                        .rounded_full()
                        .bg(rgb(if active { theme.pane } else { theme.raise }))
                        .text_size(px(10.5))
                        .text_color(rgb(if active { theme.acc } else { theme.mut_ }))
                        .child(n.to_string())
                }))
        };

    let changes_btn = seg_btn(
        "rev-changes",
        ReviewTab::Changes,
        "Alterações",
        Some(changes_count),
    );
    let files_btn = seg_btn("rev-files", ReviewTab::Files, "Arquivos", None);

    let body: AnyElement = match tab {
        ReviewTab::Changes => {
            changes_view(status, diff_rows, diff_path, theme, cx).into_any_element()
        }
        ReviewTab::Files => {
            files_view(files, file_content, file_search, theme, cx).into_any_element()
        }
    };

    let drawer = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .w_full()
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
                .gap_2()
                .h(px(44.))
                .px_3()
                .cursor_grab()
                .border_b_1()
                .border_color(rgb(theme.line))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, _, cx| {
                        this.start_review_drag(event, cx);
                    }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(11.))
                                .text_color(rgb(theme.mut_))
                                .child("⋮⋮"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(2.))
                                .p(px(2.))
                                .rounded(px(8.))
                                .bg(rgb(theme.hover))
                                .child(changes_btn)
                                .child(files_btn),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .child(
                            icon_button("rev-refresh", theme, "refresh", "Atualizar")
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.store.update(cx, |s, _| s.refresh_review());
                                })),
                        )
                        .child(
                            icon_button("rev-close", theme, "x", "Fechar painel  Ctrl+B")
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_review(cx);
                                })),
                        ),
                ),
        )
        .child(body);

    if resizing {
        drawer.into_any_element()
    } else {
        drawer
            .with_animation(
                SharedString::from(format!("review-drawer-{review_anim}")),
                Animation::new(Duration::from_millis(190)).with_easing(ease_out_quint()),
                move |el, delta| el.opacity(delta),
            )
            .into_any_element()
    }
}

fn status_colors(status: &str, theme: Theme) -> (u32, u32) {
    match status {
        "A" | "?" => (theme.ok, if theme.dark { 0x34d39920 } else { 0x16a34a1c }),
        "D" => (theme.bad, if theme.dark { 0xf8717120 } else { 0xdc26261c }),
        "R" => (theme.acc, if theme.dark { 0x7dd3fc20 } else { 0x0284c71c }),
        _ => (theme.warn, if theme.dark { 0xfbbf2420 } else { 0xd977061c }),
    }
}

fn changes_view(
    status: &WorkspaceStatus,
    diff_rows: &[DiffRow],
    diff_path: Option<&str>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> impl IntoElement {
    let all_active = diff_path.is_none();
    let branch_label = status.branch.clone();
    let total = status.changes.len();

    let all_row = div()
        .id("diff-all")
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .px(px(10.))
        .py(px(6.))
        .rounded(px(7.))
        .cursor_pointer()
        .text_size(px(12.))
        .bg(rgb(if all_active { theme.raise } else { theme.pane }))
        .text_color(rgb(if all_active { theme.fg } else { theme.mut_ }))
        .font_weight(if all_active {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .hover(|b| b.bg(rgb(theme.hover)).text_color(rgb(theme.fg)))
        .active(|b| b.opacity(0.75))
        .on_click(cx.listener(|this, _, _, cx| {
            this.store.update(cx, |s, _| s.select_diff_file(None));
        }))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .min_w_0()
                .child(icon("branch", 12., theme.acc))
                .child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(branch_label.unwrap_or_else(|| "Todas as alterações".into())),
                ),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(11.))
                .text_color(rgb(theme.mut_))
                .child(format!("{total} arq.")),
        );

    let file_rows: Vec<_> = status
        .changes
        .iter()
        .enumerate()
        .map(|(idx, ch)| {
            let active = diff_path == Some(ch.path.as_str());
            let path = ch.path.clone();
            let (file_name, dir_opt) = split_path(&ch.path);
            let (fg_color, bg_tint) = status_colors(&ch.status, theme);
            div()
                .id(SharedString::from(format!("chg-{idx}")))
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(10.))
                .py(px(5.))
                .rounded(px(7.))
                .cursor_pointer()
                .bg(rgb(if active { theme.raise } else { theme.pane }))
                .hover(|b| b.bg(rgb(theme.hover)))
                .active(|b| b.opacity(0.75))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.store
                        .update(cx, |s, _| s.select_diff_file(Some(path.clone())));
                }))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(18.))
                        .rounded(px(5.))
                        .bg(rgba(bg_tint))
                        .text_size(px(10.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(fg_color))
                        .child(ch.status.clone()),
                )
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_baseline()
                        .gap(px(6.))
                        .overflow_hidden()
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(12.))
                                .font_weight(if active {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(rgb(theme.fg))
                                .child(file_name.to_owned()),
                        )
                        .children(dir_opt.map(|dir| {
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(11.))
                                .text_color(rgb(theme.mut_))
                                .child(dir.to_owned())
                        })),
                )
        })
        .collect();

    const MAX_DIFF_ROWS: usize = 300;
    let total_rows = diff_rows.len();
    let add_bg = if theme.dark { 0x34d39916 } else { 0x16a34a14 };
    let del_bg = if theme.dark { 0xf8717118 } else { 0xdc262614 };
    let hunk_bg = if theme.dark { 0x7dd3fc10 } else { 0x0284c70e };

    let mut diff_elements: Vec<AnyElement> = diff_rows
        .iter()
        .take(MAX_DIFF_ROWS)
        .map(|row| match row {
            DiffRow::FileHeader {
                path,
                added,
                removed,
            } => {
                let (fname, dir) = split_path(path);
                let added = *added;
                let removed = *removed;
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .mt(px(8.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(7.))
                    .bg(rgb(theme.hover))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(6.))
                            .min_w_0()
                            .overflow_hidden()
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme.fg))
                                    .child(fname.to_owned()),
                            )
                            .children(dir.map(|d| {
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(10.5))
                                    .text_color(rgb(theme.mut_))
                                    .child(d.to_owned())
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(6.))
                            .font_family(MONO_FONT)
                            .text_size(px(10.5))
                            .when(added > 0, |s| {
                                s.child(div().text_color(rgb(theme.ok)).child(format!("+{added}")))
                            })
                            .when(removed > 0, |s| {
                                s.child(
                                    div()
                                        .text_color(rgb(theme.bad))
                                        .child(format!("-{removed}")),
                                )
                            }),
                    )
                    .into_any_element()
            }
            DiffRow::Hunk(label) => div()
                .mt(px(4.))
                .px(px(10.))
                .py(px(3.))
                .rounded(px(4.))
                .bg(rgba(hunk_bg))
                .font_family(MONO_FONT)
                .text_size(px(10.5))
                .text_color(rgb(theme.acc))
                .child(label.clone())
                .into_any_element(),
            DiffRow::Line {
                kind,
                line_no,
                text,
            } => {
                let (bg, sign, sign_color, text_color) = match kind {
                    DiffKind::Add => (Some(add_bg), "+", theme.ok, theme.fg),
                    DiffKind::Del => (Some(del_bg), "-", theme.bad, theme.fg),
                    DiffKind::Context => (None, " ", theme.mut_, theme.mut_),
                };
                div()
                    .flex()
                    .items_start()
                    .w_full()
                    .py(px(1.))
                    .font_family(MONO_FONT)
                    .text_size(px(MONO_SIZE - 1.))
                    .when_some(bg, |el, c| el.bg(rgba(c)))
                    .child(
                        div()
                            .flex_none()
                            .w(px(34.))
                            .pr(px(8.))
                            .text_right()
                            .text_color(rgb(theme.mut_))
                            .border_r_1()
                            .border_color(rgb(theme.line))
                            .child(line_no.map(|n| n.to_string()).unwrap_or_default()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(18.))
                            .text_center()
                            .text_color(rgb(sign_color))
                            .child(sign),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pr(px(10.))
                            .text_color(rgb(text_color))
                            .child(text.clone()),
                    )
                    .into_any_element()
            }
        })
        .collect();
    if total_rows > MAX_DIFF_ROWS {
        diff_elements.push(
            div()
                .mt_3()
                .px_3()
                .py_2()
                .rounded(px(7.))
                .bg(rgb(theme.hover))
                .text_size(px(11.5))
                .text_color(rgb(theme.mut_))
                .child(format!(
                    "Exibindo {MAX_DIFF_ROWS} de {total_rows} linhas — clique em um arquivo acima para ver o diff focado."
                ))
                .into_any_element(),
        );
    }

    let has_diff = !diff_elements.is_empty();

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
                .max_h(px(196.))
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
                            .px_2()
                            .py_3()
                            .text_size(px(12.))
                            .text_color(rgb(theme.mut_))
                            .child("Árvore de trabalho limpa — nenhuma alteração pendente."),
                    )
                }),
        )
        .child(
            div()
                .id("rev-diff-scroll")
                .flex_1()
                .min_h_0()
                .overflow_scroll()
                .px_2()
                .pb_3()
                .when(has_diff, |box_| {
                    box_.child(div().flex().flex_col().min_w_full().children(diff_elements))
                })
                .when(!has_diff, |box_| {
                    box_.child(
                        div()
                            .p_4()
                            .text_size(px(12.))
                            .text_color(rgb(theme.mut_))
                            .child("Selecione um arquivo alterado acima para inspecionar o diff."),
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
        .take(100)
        .enumerate()
        .map(|(idx, rel)| {
            let active = selected_path == Some(rel.as_str());
            let path = rel.clone();
            let (fname, dir_opt) = split_path(rel);
            div()
                .id(SharedString::from(format!("ws-file-{idx}")))
                .flex()
                .items_baseline()
                .gap(px(6.))
                .px(px(10.))
                .py(px(5.))
                .rounded(px(7.))
                .cursor_pointer()
                .bg(rgb(if active { theme.raise } else { theme.pane }))
                .hover(|b| b.bg(rgb(theme.hover)))
                .active(|b| b.opacity(0.75))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.store.update(cx, |s, _| s.open_file(path.clone()));
                }))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .font_weight(if active {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(rgb(theme.fg))
                        .child(fname.to_owned()),
                )
                .children(dir_opt.map(|dir| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(11.))
                        .text_color(rgb(theme.mut_))
                        .child(dir.to_owned())
                }))
        })
        .collect();

    let preview: AnyElement = match file_content {
        Some(fc) if fc.binary => div()
            .p_4()
            .text_size(px(12.))
            .text_color(rgb(theme.mut_))
            .child(format!("{} — arquivo binário", fc.path))
            .into_any_element(),
        Some(fc) => {
            let (fname, dir) = split_path(&fc.path);
            let copy_content = fc.content.clone();
            let total_lines = fc.content.lines().count();
            let lines: Vec<_> = fc
                .content
                .lines()
                .take(400)
                .enumerate()
                .map(|(i, line)| {
                    div()
                        .flex()
                        .py(px(1.))
                        .font_family(MONO_FONT)
                        .text_size(px(MONO_SIZE - 1.))
                        .child(
                            div()
                                .flex_none()
                                .w(px(36.))
                                .pr(px(8.))
                                .text_right()
                                .text_color(rgb(theme.mut_))
                                .border_r_1()
                                .border_color(rgb(theme.line))
                                .child(format!("{}", i + 1)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .pl(px(10.))
                                .pr(px(10.))
                                .whitespace_nowrap()
                                .text_color(rgb(theme.fg))
                                .child(line.to_owned()),
                        )
                })
                .collect();
            div()
                .flex()
                .flex_col()
                .min_w_full()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .mb_2()
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(7.))
                        .bg(rgb(theme.hover))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .gap(px(6.))
                                .min_w_0()
                                .overflow_hidden()
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(theme.fg))
                                        .child(fname.to_owned()),
                                )
                                .children(dir.map(|d| {
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(px(10.5))
                                        .text_color(rgb(theme.mut_))
                                        .child(d.to_owned())
                                })),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap(px(6.))
                                .child(div().text_size(px(10.5)).text_color(rgb(theme.mut_)).child(
                                    if fc.truncated {
                                        format!("{total_lines}+ linhas")
                                    } else {
                                        format!("{total_lines} linhas")
                                    },
                                ))
                                .child(
                                    icon_button("copy-file", theme, "copy", "Copiar arquivo")
                                        .on_click(move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                copy_content.clone(),
                                            ));
                                        }),
                                ),
                        ),
                )
                .children(lines)
                .into_any_element()
        }
        None => div()
            .p_4()
            .text_size(px(12.))
            .text_color(rgb(theme.mut_))
            .child("Selecione um arquivo acima para visualizar o código.")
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
                        .py(px(3.))
                        .rounded(px(8.))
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
                .h(px(196.))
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
                .overflow_scroll()
                .p_2()
                .child(preview),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn parses_unified_diff_into_clean_rows() {
        let patch = "\
diff --git a/src/app.rs b/src/app.rs
index 0000000..1234567 100644
--- a/src/app.rs
+++ b/src/app.rs
@@ -10,3 +10,4 @@ fn main()
 let a = 1;
-let b = 2;
+let b = 3;
+let c = 4;
";
        let rows = parse_unified_diff(patch);
        assert_eq!(
            rows[0],
            DiffRow::FileHeader {
                path: "src/app.rs".into(),
                added: 2,
                removed: 1,
            }
        );
        assert_eq!(rows[1], DiffRow::Hunk("L10 · fn main()".into()));
        assert_eq!(
            rows[2],
            DiffRow::Line {
                kind: DiffKind::Context,
                line_no: Some(10),
                text: "let a = 1;".into(),
            }
        );
        assert_eq!(
            rows[3],
            DiffRow::Line {
                kind: DiffKind::Del,
                line_no: Some(11),
                text: "let b = 2;".into(),
            }
        );
        assert_eq!(
            rows[4],
            DiffRow::Line {
                kind: DiffKind::Add,
                line_no: Some(11),
                text: "let b = 3;".into(),
            }
        );
    }
}
