//! Painel lateral direito de Arquivos e modal amplo de revisão de alterações Git.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Weak};

use flux_protocol::{FileContent, WorkspaceStatus, tr, trf};
use gpui_kit::component::input::{Editor, EditorState, Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    blocks::diff_card::diff_stats,
    components::{ButtonKind, button, icon, icon_button},
    motion,
    shell::Shell,
    shell::line_note::{LineNote, LinePick},
    state::Store,
    state::{DraftStatus, FileDraft, simple_line_diff},
    theme::{MONO_FONT, MONO_SIZE, Theme},
};

/// Divide `a/b/file.rs` em `("file.rs", Some("a/b"))`.
pub(crate) fn split_path(path: &str) -> (&str, Option<&str>) {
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
            rows.push(DiffRow::Hunk(
                tr!("Arquivo binário alterado", "Binary file changed").into(),
            ));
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
                    .unwrap_or_else(|| trf!("Linha {new_start}", "Line {new_start}"));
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

/// Ícone, cor e nome de cada código do Git.
fn status_look(status: &str, theme: Theme) -> (&'static str, u32, &'static str) {
    match status {
        "A" | "?" => ("plus", theme.ok, tr!("Arquivo novo", "New file")),
        "D" => ("minus", theme.bad, tr!("Removido", "Deleted")),
        "R" => ("chevron-right", theme.acc, tr!("Renomeado", "Renamed")),
        "U" => ("x", theme.bad, tr!("Em conflito", "Conflicted")),
        _ => ("diff", theme.warn, tr!("Modificado", "Modified")),
    }
}

/// Selo do arquivo nas listas de alterações; o nome do estado fica na dica.
pub(crate) fn status_badge(status: &str, index: usize, theme: Theme) -> AnyElement {
    let (name, color, label) = status_look(status, theme);
    div()
        .id(("file-status", index))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(18.))
        .rounded(px(crate::theme::radius::SM))
        .bg(rgba(theme.tint(color)))
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(label).build(window, cx)
        })
        .child(crate::components::icon(name, 11., color))
        .into_any_element()
}

pub(crate) fn diff_content_view(
    diff_rows: &[DiffRow],
    diff_path: Option<&str>,
    max_rows: usize,
    theme: Theme,
    note: Option<&LineNote>,
    note_input: &Entity<InputState>,
    cx: &mut Context<Shell>,
) -> (Vec<AnyElement>, bool) {
    let total_rows = diff_rows.len();
    let add_bg = theme.tint(theme.ok);
    let del_bg = theme.tint(theme.bad);
    let hunk_bg = theme.tint(theme.mut_);

    let mut file = diff_path.unwrap_or_default().to_owned();
    let mut diff_elements: Vec<AnyElement> = diff_rows
        .iter()
        .take(max_rows)
        .enumerate()
        .map(|(index, row)| match row {
            DiffRow::FileHeader {
                path,
                added,
                removed,
            } => {
                file.clone_from(path);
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
                    .rounded(px(crate::theme::radius::MD))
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
                .rounded(px(crate::theme::radius::SM))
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
                let picked = LinePick {
                    file: file.clone(),
                    line: *line_no,
                    kind: *kind,
                    text: text.clone(),
                };
                let open = note.filter(|note| note.pick == picked);
                let row = div()
                    .id(("diff-line", index))
                    .debug_selector(move || format!("diff-line-{index}"))
                    .cursor_pointer()
                    .hover(|row| row.bg(rgb(theme.hover)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_line_note(picked.clone(), window, cx);
                    }))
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
                    );
                match open {
                    Some(note) => div()
                        .flex()
                        .flex_col()
                        .w_full()
                        .child(row)
                        .child(line_note_view(note, note_input, theme, cx))
                        .into_any_element(),
                    None => row.into_any_element(),
                }
            }
        })
        .collect();
    if total_rows > max_rows {
        diff_elements.push(
            div()
                .mt_3()
                .px_3()
                .py_2()
                .rounded(px(crate::theme::radius::MD))
                .bg(rgb(theme.hover))
                .text_size(px(11.5))
                .text_color(rgb(theme.mut_))
                .child(trf!(
                    "Exibindo {max_rows} de {total_rows} linhas — clique em um arquivo ao lado para ver o diff focado.",
                    "Showing {max_rows} of {total_rows} lines — click a file on the side to view the focused diff."
                ))
                .into_any_element(),
        );
    }
    let has_diff = !diff_elements.is_empty();
    (diff_elements, has_diff)
}

/// Modal amplo de revisão de alterações Git (2 colunas: lista de arquivos + diff estruturado).
#[allow(clippy::too_many_arguments)]
pub fn diff_modal_view(
    status: &WorkspaceStatus,
    diff_rows: &[DiffRow],
    diff_path: Option<&str>,
    branch_mode: bool,
    anim: u64,
    theme: Theme,
    note: Option<&LineNote>,
    note_input: &Entity<InputState>,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let total_files = status.changes.len();
    let (total_added, total_removed, per_file) = diff_stats(diff_rows);
    let branch_label = status.branch.clone().unwrap_or_else(|| "HEAD".into());
    let file_noun = if total_files == 1 {
        tr!("arquivo", "file")
    } else {
        tr!("arquivos", "files")
    };

    let all_active = diff_path.is_none();
    let all_row = div()
        .id("diff-modal-all")
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .px(px(10.))
        .py(px(7.))
        .rounded(px(crate::theme::radius::MD))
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
                .child(tr!("Todas as alterações", "All changes")),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(11.))
                .text_color(rgb(theme.mut_))
                .child(total_files.to_string()),
        );

    let file_rows: Vec<_> = status
        .changes
        .iter()
        .enumerate()
        .map(|(idx, ch)| {
            let active = diff_path == Some(ch.path.as_str());
            let path = ch.path.clone();
            let (file_name, dir_opt) = split_path(&ch.path);
            let (f_add, f_del) = per_file.get(&ch.path).copied().unwrap_or((0, 0));

            div()
                .id(SharedString::from(format!("diff-modal-chg-{idx}")))
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(10.))
                .py(px(6.))
                .rounded(px(crate::theme::radius::MD))
                .cursor_pointer()
                .bg(rgb(if active { theme.raise } else { theme.pane }))
                .hover(|b| b.bg(rgb(theme.hover)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.store
                        .update(cx, |s, _| s.select_diff_file(Some(path.clone())));
                }))
                .child(status_badge(&ch.status, idx, theme))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(
                            div()
                                .truncate()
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
                                .truncate()
                                .text_size(px(10.5))
                                .text_color(rgb(theme.mut_))
                                .child(dir.to_owned())
                        })),
                )
                .when(f_add > 0 || f_del > 0, |r| {
                    r.child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(4.))
                            .font_family(MONO_FONT)
                            .text_size(px(10.))
                            .when(f_add > 0, |s| {
                                s.child(div().text_color(rgb(theme.ok)).child(format!("+{f_add}")))
                            })
                            .when(f_del > 0, |s| {
                                s.child(div().text_color(rgb(theme.bad)).child(format!("-{f_del}")))
                            }),
                    )
                })
        })
        .collect();

    let (diff_elements, has_diff) =
        diff_content_view(diff_rows, diff_path, 2000, theme, note, note_input, cx);

    let header = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .gap_3()
        .h(px(52.))
        .px_4()
        .border_b_1()
        .border_color(rgb(theme.line))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(28.))
                        .rounded(px(crate::theme::radius::MD))
                        .bg(rgb(theme.raise))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .child(icon("branch", 14., theme.acc)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme.fg))
                                .child(tr!("Revisar alterações", "Review changes")),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .text_size(px(11.5))
                                .text_color(rgb(theme.mut_))
                                .child(format!("{branch_label} · {total_files} {file_noun}"))
                                .when(total_added > 0 || total_removed > 0, |r| {
                                    r.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .font_family(MONO_FONT)
                                            .text_size(px(11.))
                                            .when(total_added > 0, |s| {
                                                s.child(
                                                    div()
                                                        .text_color(rgb(theme.ok))
                                                        .child(format!("+{total_added}")),
                                                )
                                            })
                                            .when(total_removed > 0, |s| {
                                                s.child(
                                                    div()
                                                        .text_color(rgb(theme.bad))
                                                        .child(format!("-{total_removed}")),
                                                )
                                            }),
                                    )
                                }),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .children(
                    [
                        (
                            "diff-scope-branch",
                            true,
                            tr!("Branch inteira", "Whole branch"),
                        ),
                        ("diff-scope-pending", false, tr!("Não enviadas", "Unsent")),
                    ]
                    .map(|(id, value, label)| {
                        let kind = if branch_mode == value {
                            ButtonKind::Primary
                        } else {
                            ButtonKind::Secondary
                        };
                        button(id, theme, kind, label).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.store.update(cx, |s, _| s.set_review_branch(value));
                            },
                        ))
                    }),
                )
                .child(
                    icon_button(
                        "diff-modal-refresh",
                        theme,
                        "refresh",
                        tr!("Atualizar", "Refresh"),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.store.update(cx, |s, _| s.refresh_review());
                    })),
                )
                .child(
                    icon_button(
                        "diff-modal-close",
                        theme,
                        "x",
                        tr!("Fechar  Esc", "Close  Esc"),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_diff_modal(cx);
                    })),
                ),
        );

    let modal_box = div()
        .id("diff-modal-box")
        .occlude()
        .flex()
        .flex_col()
        .w(relative(0.88))
        .h(relative(0.86))
        .max_w(px(1320.))
        .rounded(px(crate::theme::radius::XL))
        .border_1()
        .border_color(rgb(theme.line))
        .bg(rgb(theme.pane))
        .shadow_lg()
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(header)
        .child(
            div()
                .flex()
                .flex_row()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(
                    div()
                        .id("diff-modal-files")
                        .flex()
                        .flex_col()
                        .flex_none()
                        .w(px(260.))
                        .h_full()
                        .overflow_y_scroll()
                        .p_2()
                        .gap(px(2.))
                        .border_r_1()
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
                                    .child(if branch_mode {
                                        tr!(
                                            "Nada mudou em relação à principal.",
                                            "Nothing changed from the main branch."
                                        )
                                    } else {
                                        tr!("Nenhuma alteração pendente.", "No pending changes.")
                                    }),
                            )
                        }),
                )
                .child(
                    div()
                        .id("diff-modal-diff")
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_scroll()
                        .px_4()
                        .pb_4()
                        .when(has_diff, |box_| {
                            box_.child(div().flex().flex_col().min_w_full().children(diff_elements))
                        })
                        .when(!has_diff, |box_| {
                            box_.child(
                                div()
                                    .p_6()
                                    .text_size(px(12.5))
                                    .text_color(rgb(theme.mut_))
                                    .child(tr!(
                                        "Selecione um arquivo alterado ao lado para inspecionar o diff.",
                                        "Select a changed file on the side to inspect its diff."
                                    )),
                            )
                        }),
                ),
        )
        .with_animation(
            SharedString::from(format!("diff-modal-open-{anim}")),
            motion::anim(motion::DURATION_MS),
            |el, delta| el.mt(px(14.0 * (1.0 - delta))).opacity(delta),
        );

    div()
        .id("diff-modal-backdrop")
        .occlude()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(crate::theme::fixed::SCRIM))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.close_diff_modal(cx);
            }),
        )
        .child(modal_box)
        .into_any_element()
}

/// Campo aberto embaixo da linha escolhida; depois do envio, só o aviso.
fn line_note_view(
    note: &LineNote,
    input: &Entity<InputState>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let card = div()
        .flex()
        .items_center()
        .gap_2()
        .mx(px(52.))
        .my(px(4.))
        .px(px(10.))
        .py(px(6.))
        .rounded(px(crate::theme::radius::MD))
        .border_1()
        .border_color(rgb(theme.line))
        .bg(rgb(theme.raise))
        .text_size(px(12.));
    if note.sent {
        return card
            .debug_selector(|| "line-note-sent".into())
            .text_color(rgb(theme.mut_))
            .child(tr!(
                "Comentário enviado ao agente.",
                "Comment sent to the agent."
            ))
            .into_any_element();
    }
    card.child(
        div()
            .flex_1()
            .min_w_0()
            .child(Input::new(input).appearance(false)),
    )
    .child(
        button(
            "line-note-send",
            theme,
            ButtonKind::Primary,
            tr!("Enviar ao agente", "Send to agent"),
        )
        .debug_selector(|| "line-note-send".into())
        .on_click(cx.listener(|this, _, window, cx| {
            this.send_line_note(window, cx);
        })),
    )
    .into_any_element()
}

fn readonly_lines_preview(
    fc: &FileContent,
    back: Option<AnyElement>,
    notice: &str,
    theme: Theme,
) -> AnyElement {
    let (fname, dir) = split_path(&fc.path);
    let copy_content = fc.content.clone();
    let total_lines = fc.content.lines().count();
    let warn_bg = theme.tint(theme.warn);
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
        .flex_1()
        .min_h_0()
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .gap_2()
                .px(px(10.))
                .py(px(6.))
                .border_b_1()
                .border_color(rgb(theme.line))
                .bg(rgb(theme.hover))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(6.))
                        .min_w_0()
                        .overflow_hidden()
                        .children(back)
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
                                trf!("{total_lines}+ linhas", "{total_lines}+ lines")
                            } else {
                                trf!("{total_lines} linhas", "{total_lines} lines")
                            },
                        ))
                        .child(
                            icon_button(
                                "copy-file",
                                theme,
                                "copy",
                                tr!("Copiar arquivo", "Copy file"),
                            )
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copy_content.clone(),
                                ));
                            }),
                        ),
                ),
        )
        .child(
            div()
                .flex_none()
                .px(px(10.))
                .py(px(6.))
                .bg(rgba(warn_bg))
                .border_b_1()
                .border_color(rgb(theme.line))
                .text_size(px(11.5))
                .text_color(rgb(theme.warn))
                .child(notice.to_owned()),
        )
        .child(
            div()
                .id("rev-file-readonly")
                .debug_selector(|| "rev-file-readonly".to_owned())
                .flex_1()
                .min_h_0()
                .overflow_scroll()
                .p_2()
                .child(div().flex().flex_col().min_w_full().children(lines)),
        )
        .into_any_element()
}

fn editor_action_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    fg: u32,
    border: u32,
    bg: u32,
    enabled: bool,
    hover_bg: u32,
) -> Stateful<Div> {
    let id: SharedString = id.into();
    let dbg_id = id.clone();
    div()
        .id(id)
        .debug_selector(move || dbg_id.to_string())
        .flex_none()
        .px(px(8.))
        .py(px(3.))
        .rounded(px(crate::theme::radius::MD))
        .border_1()
        .border_color(rgb(border))
        .bg(rgb(bg))
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(fg))
        .when(enabled, |el| {
            el.cursor_pointer().hover(move |b| b.bg(rgb(hover_bg)))
        })
        .when(!enabled, |el| el.opacity(0.55))
        .child(label.into())
}

/// Árvore de arquivos; as linhas só são refeitas quando a lista, o filtro ou as pastas mudam.
#[derive(Default)]
pub(crate) struct FileTree {
    files: Weak<Vec<String>>,
    query: String,
    open: HashSet<String>,
    rows: Option<Arc<Vec<TreeRow>>>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct TreeRow {
    /// Caminho completo do arquivo ou da pasta.
    path: String,
    depth: usize,
    /// `Some(aberta)` para pasta.
    folder: Option<bool>,
}

impl FileTree {
    fn rows(&mut self, files: &Arc<Vec<String>>, query: &str) -> Arc<Vec<TreeRow>> {
        let same = self.query == query && self.files.ptr_eq(&Arc::downgrade(files));
        if let Some(rows) = self.rows.as_ref().filter(|_| same) {
            return Arc::clone(rows);
        }
        self.files = Arc::downgrade(files);
        self.query = query.to_owned();
        let rows = Arc::new(if query.is_empty() {
            tree_rows(files, &self.open)
        } else {
            files
                .iter()
                .filter(|f| f.to_lowercase().contains(query))
                .map(|f| TreeRow {
                    path: f.clone(),
                    depth: 0,
                    folder: None,
                })
                .collect()
        });
        self.rows = Some(Arc::clone(&rows));
        rows
    }

    fn toggle(&mut self, folder: &str) {
        if !self.open.remove(folder) {
            self.open.insert(folder.to_owned());
        }
        self.rows = None;
    }

    /// Abre as pastas até `file`, para ele aparecer ao voltar para a árvore.
    fn reveal(&mut self, file: &str) {
        for (at, _) in file.match_indices('/') {
            self.open.insert(file[..at].to_owned());
        }
        self.rows = None;
    }
}

/// Pastas antes de arquivos, em ordem alfabética; só o conteúdo das pastas abertas.
fn tree_rows(files: &[String], open: &HashSet<String>) -> Vec<TreeRow> {
    fn order(a: &str, b: &str) -> std::cmp::Ordering {
        match (a.split_once('/'), b.split_once('/')) {
            (Some((x, a)), Some((y, b))) => x.cmp(y).then_with(|| order(a, b)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.cmp(b),
        }
    }
    let mut sorted: Vec<&str> = files.iter().map(String::as_str).collect();
    sorted.sort_by(|a, b| order(a, b));
    let mut rows = Vec::new();
    let mut last = "";
    'files: for file in sorted {
        for (depth, (at, _)) in file.match_indices('/').enumerate() {
            let folder = &file[..at];
            let is_open = open.contains(folder);
            // Pasta ainda não listada: o arquivo anterior não estava dentro dela.
            if !last.starts_with(&file[..=at]) {
                rows.push(TreeRow {
                    path: folder.to_owned(),
                    depth,
                    folder: Some(is_open),
                });
            }
            if !is_open {
                last = file;
                continue 'files;
            }
        }
        rows.push(TreeRow {
            path: file.to_owned(),
            depth: file.matches('/').count(),
            folder: None,
        });
        last = file;
    }
    rows
}

/// O que a linha mostra além do caminho.
struct RowState {
    active: bool,
    dot: Option<u32>,
    /// No filtro, o nome vem acompanhado da pasta.
    flat: bool,
}

fn file_row(
    index: usize,
    row: &TreeRow,
    state: RowState,
    tree: Rc<RefCell<FileTree>>,
    store: Entity<Store>,
    theme: Theme,
) -> AnyElement {
    let path = row.path.clone();
    let (name, dir) = split_path(&row.path);
    let folder = row.folder;
    let glyph = match folder {
        Some(_) => "folder",
        None => "file",
    };
    div()
        .id(("ws-file", index))
        .debug_selector({
            let path = row.path.clone();
            move || format!("ws-file-{path}")
        })
        .flex()
        .items_center()
        .gap(px(6.))
        .w_full()
        .h(px(26.))
        .pl(px(6. + 14. * row.depth as f32))
        .pr(px(8.))
        .rounded(px(crate::theme::radius::MD))
        .cursor_pointer()
        .when(state.active, |el| el.bg(rgb(theme.raise)))
        .hover(|b| b.bg(rgb(theme.hover)))
        .active(|b| b.opacity(0.75))
        .on_click(move |_, _, cx| {
            if folder.is_some() {
                tree.borrow_mut().toggle(&path);
                store.update(cx, |_, cx| cx.notify());
            } else {
                store.update(cx, |s, cx| {
                    s.open_file(path.clone());
                    cx.notify();
                });
            }
        })
        // Coluna fixa da seta: nomes de pastas e arquivos começam no mesmo ponto.
        .child(div().flex_none().w(px(12.)).children(folder.map(|open| {
            icon(
                if open {
                    "chevrons-down"
                } else {
                    "chevron-right"
                },
                12.,
                theme.mut_,
            )
        })))
        .child(icon(glyph, 13., theme.mut_))
        .child(
            div()
                .flex_none()
                .max_w_full()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(12.5))
                .text_color(rgb(theme.fg))
                .child(name.to_owned()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(11.))
                .text_color(rgb(theme.mut_))
                .children(dir.filter(|_| state.flat).map(str::to_owned)),
        )
        .children(
            state
                .dot
                .map(|color| div().flex_none().size(px(7.)).rounded_full().bg(rgb(color))),
        )
        .into_any_element()
}

/// Volta do arquivo aberto para a árvore, já na pasta dele.
fn back_button(
    path: &str,
    tree: &Rc<RefCell<FileTree>>,
    store: &Entity<Store>,
    theme: Theme,
) -> AnyElement {
    let (path, tree, store) = (path.to_owned(), Rc::clone(tree), store.clone());
    icon_button(
        "file-back",
        theme,
        "chevron-left",
        tr!("Voltar aos arquivos", "Back to files"),
    )
    .on_click(move |_, _, cx| {
        tree.borrow_mut().reveal(&path);
        store.update(cx, |s, cx| {
            s.browsing_files = true;
            cx.notify();
        });
    })
    .into_any_element()
}

/// Arquivo do projeto que o painel mostra como imagem.
fn image_file(workspace_id: Option<&str>, rel: &str, store: &Store) -> Option<std::path::PathBuf> {
    let workspace = store
        .workspaces
        .iter()
        .find(|w| Some(w.id.as_str()) == workspace_id)?;
    let path = std::path::Path::new(&workspace.path).join(rel);
    crate::blocks::attachments::local_image_path(path.to_str()?)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn files_view(
    workspace_id: Option<&str>,
    store: &Entity<Store>,
    files: &Arc<Vec<String>>,
    tree: &Rc<RefCell<FileTree>>,
    browsing: bool,
    file_content: Option<&FileContent>,
    file_draft: Option<&FileDraft>,
    dirty: HashMap<String, DraftStatus>,
    orphaned_drafts: &[FileDraft],
    file_error: Option<&str>,
    write_notice: Option<(&str, bool)>,
    editor_readonly: bool,
    file_search: &Entity<InputState>,
    file_editor: &Entity<EditorState>,
    save_as_input: &Entity<InputState>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> impl IntoElement {
    let query = file_search.read(cx).value().trim().to_lowercase();
    let selected_path: Option<SharedString> = file_draft
        .map(|d| d.path.as_str())
        .or_else(|| file_content.map(|f| f.path.as_str()))
        .map(|path| path.to_owned().into());
    let show_tree = selected_path.is_none() || browsing;
    let rows = tree.borrow_mut().rows(files, &query);
    let flat = !query.is_empty();
    let back = selected_path
        .as_deref()
        .map(|path| back_button(path, tree, store, theme));
    // Só as linhas visíveis são montadas: o custo não cresce com o número de arquivos.
    let file_list = uniform_list("rev-files-rows", rows.len(), {
        let tree = Rc::clone(tree);
        let store = store.clone();
        move |range: std::ops::Range<usize>, _, _| {
            range
                .map(|index| {
                    let row = &rows[index];
                    let file = row.folder.is_none();
                    let state = RowState {
                        active: file && selected_path.as_deref() == Some(row.path.as_str()),
                        dot: dirty.get(&row.path).map(|status| match status {
                            DraftStatus::Conflict => theme.warn,
                            DraftStatus::Unsaved => theme.acc,
                        }),
                        flat,
                    };
                    file_row(index, row, state, Rc::clone(&tree), store.clone(), theme)
                })
                .collect()
        }
    })
    .size_full();

    let preview: AnyElement = if let Some(err) = file_error
        && file_draft.is_none()
    {
        div()
            .p_2()
            .text_size(px(12.))
            .text_color(rgb(theme.bad))
            .children(back)
            .child(div().p_2().child(err.to_owned()))
            .into_any_element()
    } else if file_draft.is_none()
        && let Some(fc) = file_content
        && fc.binary
        && let Some(image) = image_file(workspace_id, &fc.path, store.read(cx))
    {
        div()
            .size_full()
            .flex()
            .flex_col()
            .p_2()
            .children(back)
            .child(
                div()
                    .debug_selector(|| "rev-file-image".to_owned())
                    .flex_1()
                    .min_h_0()
                    .p_2()
                    .child(img(image).size_full().object_fit(ObjectFit::ScaleDown)),
            )
            .into_any_element()
    } else if file_draft.is_none()
        && let Some(fc) = file_content
        && fc.binary
    {
        div()
            .p_2()
            .text_size(px(12.))
            .text_color(rgb(theme.mut_))
            .children(back)
            .child(div().p_2().child(trf!(
                "{} — arquivo binário (edição indisponível).",
                "{} — binary file (editing unavailable).",
                fc.path
            )))
            .into_any_element()
    } else if file_draft.is_none()
        && let Some(fc) = file_content
        && fc.truncated
    {
        readonly_lines_preview(
            fc,
            back,
            tr!(
                "Arquivo maior que 512 KiB — somente leitura para evitar perda de conteúdo.",
                "File larger than 512 KiB — read-only to prevent content loss."
            ),
            theme,
        )
    } else if file_draft.is_none()
        && let Some(fc) = file_content
        && !fc.utf8_valid
    {
        readonly_lines_preview(
            fc,
            back,
            tr!(
                "Codificação não é UTF-8 válido — somente leitura para evitar corrupção do arquivo.",
                "Encoding is not valid UTF-8 — read-only to prevent file corruption."
            ),
            theme,
        )
    } else if file_draft.is_none()
        && let Some(fc) = file_content
        && let Some(reason) = fc.readonly_reason.as_deref()
    {
        readonly_lines_preview(fc, back, reason, theme)
    } else if file_draft.is_some() || file_content.is_some_and(FileContent::is_editable) {
        let active_ws = file_draft
            .map(|d| d.workspace_id.clone())
            .or_else(|| workspace_id.map(str::to_owned))
            .unwrap_or_default();
        let active_path = file_draft
            .map(|d| d.path.clone())
            .or_else(|| file_content.map(|f| f.path.clone()))
            .unwrap_or_default();
        let total_lines = file_draft
            .map(|d| d.content.as_str())
            .or_else(|| file_content.map(|f| f.content.as_str()))
            .unwrap_or_default()
            .split('\n')
            .count();
        let store = store.clone();
        let copy_key = (active_ws.clone(), active_path.clone());
        let (fname, dir) = split_path(&active_path);

        let unsaved_bg = if theme.dark { 0x5b9bff18 } else { 0x2563eb14 };
        let conflict_bg = if theme.dark { 0xf0ad4e1d } else { 0x8f5a0614 };
        let add_bg = theme.tint(theme.ok);
        let del_bg = theme.tint(theme.bad);

        let subbar = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_2()
            .px(px(8.))
            .py(px(5.))
            .border_b_1()
            .border_color(rgb(theme.line))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .overflow_hidden()
                    .children(back)
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.5))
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
                            .text_size(px(11.))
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
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(rgb(theme.mut_))
                            .child(trf!("{total_lines} linhas", "{total_lines} lines")),
                    )
                    .child(
                        icon_button(
                            "copy-file",
                            theme,
                            "copy",
                            tr!("Copiar arquivo", "Copy file"),
                        )
                        .on_click(move |_, _, cx| {
                            let s = store.read(cx);
                            let text = s
                                .file_drafts
                                .get(&copy_key)
                                .map(|d| d.content.clone())
                                .or_else(|| s.ws_file.as_ref().map(|f| f.content.clone()));
                            if let Some(text) = text {
                                cx.write_to_clipboard(ClipboardItem::new_string(text));
                            }
                        }),
                    ),
            );

        let banner: Option<AnyElement> =
            file_draft.map(|draft| {
                let ws_d = active_ws.clone();
                let path_d = active_path.clone();
                match draft.status {
                    DraftStatus::Unsaved => {
                        let ws_save = ws_d.clone();
                        let path_save = path_d.clone();
                        let saving = draft.saving;
                        div()
                            .id("editor-banner-unsaved")
                            .debug_selector(|| "editor-banner-unsaved".to_owned())
                            .flex()
                            .flex_col()
                            .flex_none()
                            .gap(px(4.))
                            .px(px(10.))
                            .py(px(7.))
                            .bg(rgba(unsaved_bg))
                            .border_b_1()
                            .border_color(rgb(theme.line))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(5.))
                                            .min_w_0()
                                            .overflow_hidden()
                                            .text_size(px(11.5))
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(rgb(theme.acc))
                                                    .child(tr!("Não salvo:", "Unsaved:")),
                                            )
                                            .child(
                                                div()
                                                    .truncate()
                                                    .font_family(MONO_FONT)
                                                    .text_color(rgb(theme.fg))
                                                    .child(draft.path.clone()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_none()
                                            .items_center()
                                            .gap(px(5.))
                                            .child(
                                                editor_action_button(
                                                    "editor-discard-btn",
                                                    tr!("Descartar", "Discard"),
                                                    theme.fg,
                                                    theme.line,
                                                    theme.raise,
                                                    !saving,
                                                    theme.hover,
                                                )
                                                .when(!saving, |b| {
                                                    b.on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.discard_active_file(
                                                                &ws_d, &path_d, window, cx,
                                                            );
                                                        },
                                                    ))
                                                }),
                                            )
                                            .child(
                                                editor_action_button(
                                                    "editor-save-btn",
                                                    if saving {
                                                        tr!("Salvando…", "Saving…")
                                                    } else {
                                                        tr!("Salvar", "Save")
                                                    },
                                                    theme.acc,
                                                    theme.acc,
                                                    theme.pane,
                                                    !saving,
                                                    theme.raise,
                                                )
                                                .when(!saving, |b| {
                                                    b.on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            this.store.update(cx, |s, _| {
                                                                s.save_draft(&ws_save, &path_save);
                                                            });
                                                            cx.notify();
                                                        },
                                                    ))
                                                }),
                                            ),
                                    ),
                            )
                            .when_some(draft.error.clone(), |col, err| {
                                col.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(rgb(theme.bad))
                                        .child(err),
                                )
                            })
                            .into_any_element()
                    }
                    DraftStatus::Conflict => {
                        let ws_diff = ws_d.clone();
                        let path_diff = path_d.clone();
                        let ws_reload = ws_d.clone();
                        let path_reload = path_d.clone();
                        let ws_save_as = ws_d.clone();
                        let path_save_as = path_d.clone();
                        let saving = draft.saving;
                        let show_diff = draft.show_diff;
                        let conflict_msg = match draft.conflict.as_ref().map(|c| c.reason.as_str())
                        {
                            Some("O arquivo mudou no disco.") | None => {
                                trf!("{} mudou no disco.", "{} changed on disk.", draft.path)
                            }
                            Some(reason) => format!("{} — {reason}", draft.path),
                        };
                        let has_disk_text = draft
                            .conflict
                            .as_ref()
                            .and_then(|c| c.disk_content.as_deref())
                            .is_some();

                        div()
                            .id("editor-banner-conflict")
                            .debug_selector(|| "editor-banner-conflict".to_owned())
                            .flex()
                            .flex_col()
                            .flex_none()
                            .gap(px(6.))
                            .px(px(10.))
                            .py(px(7.))
                            .bg(rgba(conflict_bg))
                            .border_b_1()
                            .border_color(rgb(theme.line))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .min_w_0()
                                    .text_size(px(11.5))
                                    .child(
                                        div()
                                            .flex_none()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme.warn))
                                            .child(tr!("Conflito:", "Conflict:")),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_color(rgb(theme.fg))
                                            .child(conflict_msg),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(5.))
                                    .when(has_disk_text, |row| {
                                        row.child(
                                            editor_action_button(
                                                "editor-toggle-diff-btn",
                                                if show_diff {
                                                    tr!("Ocultar diferença", "Hide difference")
                                                } else {
                                                    tr!("Mostrar diferença", "Show difference")
                                                },
                                                theme.fg,
                                                theme.line,
                                                theme.raise,
                                                true,
                                                theme.hover,
                                            )
                                            .on_click(
                                                cx.listener(move |this, _, _, cx| {
                                                    this.store.update(cx, |s, _| {
                                                        s.toggle_conflict_diff(
                                                            &ws_diff, &path_diff,
                                                        );
                                                    });
                                                    cx.notify();
                                                }),
                                            ),
                                        )
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap(px(5.))
                                            .child(
                                                editor_action_button(
                                                    "editor-reload-btn",
                                                    tr!("Recarregar", "Reload"),
                                                    theme.fg,
                                                    theme.line,
                                                    theme.raise,
                                                    !saving,
                                                    theme.hover,
                                                )
                                                .when(!saving, |b| {
                                                    b.on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.reload_active_file(
                                                                &ws_reload,
                                                                &path_reload,
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                }),
                                            )
                                            .child(
                                                editor_action_button(
                                                    "editor-save-as-btn",
                                                    tr!(
                                                        "Salvar como novo arquivo",
                                                        "Save as new file"
                                                    ),
                                                    theme.warn,
                                                    theme.warn,
                                                    theme.pane,
                                                    !saving,
                                                    theme.raise,
                                                )
                                                .when(!saving, |b| {
                                                    b.on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.open_save_as(
                                                                &ws_save_as,
                                                                &path_save_as,
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                }),
                                            ),
                                    ),
                            )
                            .when_some(draft.error.clone(), |col, err| {
                                col.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(rgb(theme.bad))
                                        .child(err),
                                )
                            })
                            .into_any_element()
                    }
                }
            });

        let save_as_bar: Option<AnyElement> = file_draft.filter(|d| d.save_as_open).map(|draft| {
            let ws_ok = active_ws.clone();
            let path_ok = active_path.clone();
            let ws_cancel = active_ws.clone();
            let path_cancel = active_path.clone();
            let saving = draft.saving;
            div()
                .id("editor-save-as-bar")
                .debug_selector(|| "editor-save-as-bar".to_owned())
                .flex()
                .flex_col()
                .flex_none()
                .gap(px(5.))
                .px(px(10.))
                .py(px(7.))
                .bg(rgb(theme.hover))
                .border_b_1()
                .border_color(rgb(theme.line))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px_2()
                                .py(px(2.))
                                .rounded(px(crate::theme::radius::MD))
                                .bg(rgb(theme.pane))
                                .border_1()
                                .border_color(rgb(theme.line))
                                .child(Input::new(save_as_input).appearance(false)),
                        )
                        .child(
                            editor_action_button(
                                "editor-save-as-cancel",
                                tr!("Cancelar", "Cancel"),
                                theme.fg,
                                theme.line,
                                theme.raise,
                                !saving,
                                theme.hover,
                            )
                            .when(!saving, |b| {
                                b.on_click(cx.listener(move |this, _, _, cx| {
                                    this.store.update(cx, |s, _| {
                                        s.set_save_as_open(&ws_cancel, &path_cancel, false);
                                    });
                                    this.save_as_target = None;
                                    cx.notify();
                                }))
                            }),
                        )
                        .child(
                            editor_action_button(
                                "editor-save-as-confirm",
                                if saving {
                                    tr!("Salvando…", "Saving…")
                                } else {
                                    tr!("Confirmar", "Confirm")
                                },
                                theme.acc,
                                theme.acc,
                                theme.pane,
                                !saving,
                                theme.raise,
                            )
                            .when(!saving, |b| {
                                b.on_click(cx.listener(move |this, _, _, cx| {
                                    this.confirm_save_as(&ws_ok, &path_ok, cx);
                                }))
                            }),
                        ),
                )
                .when_some(draft.save_as_error.clone(), |col, err| {
                    col.child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme.bad))
                            .child(err),
                    )
                })
                .into_any_element()
        });

        let conflict_diff_box: Option<AnyElement> = file_draft
            .filter(|d| d.status == DraftStatus::Conflict && d.show_diff)
            .and_then(|draft| {
                let conflict = draft.conflict.as_ref()?;
                let body: AnyElement = if let Some(disk_text) = conflict.disk_content.as_deref() {
                    let rows = simple_line_diff(disk_text, &draft.content, 80);
                    if rows.is_empty() {
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme.mut_))
                            .child(tr!(
                                "Sem diferença textual visível (conteúdo idêntico ou apenas fim de linha).",
                                "No visible textual difference (identical content or line endings only)."
                            ))
                            .into_any_element()
                    } else {
                        div()
                            .flex()
                            .flex_col()
                            .children(rows.into_iter().map(|(sign, text)| {
                                let (bg, fg) = match sign {
                                    '+' => (Some(add_bg), theme.ok),
                                    '-' => (Some(del_bg), theme.bad),
                                    _ => (None, theme.mut_),
                                };
                                div()
                                    .flex()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.))
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(crate::theme::radius::SM))
                                    .when_some(bg, |el, c| el.bg(rgba(c)))
                                    .text_color(rgb(fg))
                                    .child(format!("{sign} {text}"))
                            }))
                            .into_any_element()
                    }
                } else {
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme.mut_))
                        .child(conflict.reason.clone())
                        .into_any_element()
                };

                Some(
                    div()
                        .id("editor-conflict-diff")
                        .debug_selector(|| "editor-conflict-diff".to_owned())
                        .flex()
                        .flex_col()
                        .flex_none()
                        .max_h(px(150.))
                        .overflow_y_scroll()
                        .px(px(10.))
                        .py(px(7.))
                        .gap(px(4.))
                        .border_t_1()
                        .border_color(rgb(theme.line))
                        .bg(rgb(theme.pane))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(rgb(theme.mut_))
                                .child(trf!("Diferença · {}", "Difference · {}", draft.path)),
                        )
                        .child(body)
                        .into_any_element(),
                )
            });

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(subbar)
            .when_some(write_notice, |col, (msg, can_restart)| {
                col.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px(px(10.))
                        .py(px(5.))
                        .bg(rgba(conflict_bg))
                        .border_b_1()
                        .border_color(rgb(theme.line))
                        .text_size(px(11.))
                        .text_color(rgb(theme.warn))
                        .child(div().min_w_0().child(msg.to_owned()))
                        .when(can_restart, |row| {
                            row.child(
                                editor_action_button(
                                    "editor-restart-daemon-btn",
                                    tr!("Reiniciar daemon", "Restart daemon"),
                                    theme.warn,
                                    theme.warn,
                                    theme.pane,
                                    true,
                                    theme.raise,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.prompt_restart_daemon_for_ui_auth(cx);
                                    },
                                )),
                            )
                        }),
                )
            })
            .children(banner)
            .children(save_as_bar)
            .child(
                div()
                    .id("rev-file-editor-wrap")
                    .debug_selector(|| "rev-file-editor-wrap".to_owned())
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .font_family(MONO_FONT)
                    .text_size(px(MONO_SIZE - 0.5))
                    .child(
                        Editor::new(file_editor)
                            .h(relative(1.0))
                            .appearance(false)
                            .bordered(false)
                            .readonly(editor_readonly || file_draft.is_some_and(|d| d.saving)),
                    ),
            )
            .children(conflict_diff_box)
            .into_any_element()
    } else {
        div()
            .p_4()
            .text_size(px(12.))
            .text_color(rgb(theme.mut_))
            .child(tr!(
                "Selecione um arquivo acima para visualizar ou editar.",
                "Select a file above to view or edit."
            ))
            .into_any_element()
    };

    let orphaned_box = (!orphaned_drafts.is_empty()).then(|| {
        let warn_bg = theme.tint(theme.warn);
        let rows = orphaned_drafts.iter().enumerate().map(|(idx, draft)| {
            let ws_exp = draft.workspace_id.clone();
            let path_exp = draft.path.clone();
            let content_cp = draft.content.clone();
            let ws_rm = draft.workspace_id.clone();
            let path_rm = draft.path.clone();
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px(11.))
                        .text_color(rgb(theme.fg))
                        .child(draft.path.clone()),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            editor_action_button(
                                format!("orphan-copy-{idx}"),
                                tr!("Copiar", "Copy"),
                                theme.fg,
                                theme.line,
                                theme.raise,
                                true,
                                theme.hover,
                            )
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    content_cp.clone(),
                                ));
                            }),
                        )
                        .child(
                            editor_action_button(
                                format!("orphan-export-{idx}"),
                                tr!("Exportar", "Export"),
                                theme.acc,
                                theme.acc,
                                theme.pane,
                                true,
                                theme.raise,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.export_draft(&ws_exp, &path_exp, cx);
                                },
                            )),
                        )
                        .child(
                            editor_action_button(
                                format!("orphan-discard-{idx}"),
                                tr!("Descartar", "Discard"),
                                theme.bad,
                                theme.line,
                                theme.pane,
                                true,
                                theme.hover,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.discard_active_file(&ws_rm, &path_rm, window, cx);
                                },
                            )),
                        ),
                )
        });
        div()
            .id("editor-orphaned-drafts")
            .debug_selector(|| "editor-orphaned-drafts".to_owned())
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(4.))
            .px(px(10.))
            .py(px(7.))
            .bg(rgba(warn_bg))
            .border_b_1()
            .border_color(rgb(theme.line))
            .child(
                div()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme.warn))
                    .child(tr!(
                        "Rascunhos de workspace removido:",
                        "Drafts from a removed workspace:"
                    )),
            )
            .children(rows)
    });

    // Árvore ou arquivo, cada um com a altura toda; a busca fica sempre à mão.
    let body = if show_tree {
        div()
            .id("rev-files-list")
            .flex_1()
            .min_h_0()
            .px_2()
            .pb_2()
            .child(file_list)
    } else {
        div()
            .id("rev-file-preview")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(preview)
    };

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .children(orphaned_box)
        .child(
            div().flex_none().p_2().child(
                div()
                    .px_2()
                    .py(px(3.))
                    .rounded(px(crate::theme::radius::MD))
                    .bg(rgb(theme.hover))
                    .child(Input::new(file_search).appearance(false)),
            ),
        )
        .child(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn file_tree_lists_folders_first_and_only_open_ones() {
        let files: Vec<String> = ["a.txt", "src/b/c.rs", "src/a.rs", "src-x/y.rs", "z.md"]
            .map(str::to_owned)
            .to_vec();
        let shown = |open: &[&str]| -> Vec<String> {
            let open = open.iter().map(|s| s.to_string()).collect();
            tree_rows(&files, &open)
                .into_iter()
                .map(|row| format!("{}{}", "  ".repeat(row.depth), row.path))
                .collect()
        };
        assert_eq!(shown(&[]), ["src", "src-x", "a.txt", "z.md"]);
        assert_eq!(
            shown(&["src"]),
            ["src", "  src/b", "  src/a.rs", "src-x", "a.txt", "z.md"]
        );
    }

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
