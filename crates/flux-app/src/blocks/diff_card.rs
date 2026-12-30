//! Card flutuante de alterações Git empilhado na coluna direita do chat.

use std::collections::HashMap;

use flux_protocol::WorkspaceStatus;
use gpui_kit::{
    AnimationExt, AnyElement, BoxShadow, Context, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, div, linear_color_stop,
    linear_gradient, point, prelude::FluentBuilder, px, rgb, rgba,
};

use crate::{
    blocks::review::{DiffRow, split_path, status_colors},
    components::icon,
    motion,
    shell::Shell,
    theme::{MONO_FONT, Theme},
};

const CARD_WIDTH: f32 = 326.0;

/// Extrai `(total_added, total_removed, stats_por_arquivo)` dos cabeçalhos de diff já parseados.
pub fn diff_stats(rows: &[DiffRow]) -> (usize, usize, HashMap<String, (usize, usize)>) {
    let mut total_added = 0usize;
    let mut total_removed = 0usize;
    let mut per_file: HashMap<String, (usize, usize)> = HashMap::new();
    for row in rows {
        if let DiffRow::FileHeader {
            path,
            added,
            removed,
        } = row
        {
            total_added += *added;
            total_removed += *removed;
            let entry = per_file.entry(path.clone()).or_default();
            entry.0 += *added;
            entry.1 += *removed;
        }
    }
    (total_added, total_removed, per_file)
}

fn glow() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: rgba(0x000000b3).into(),
        offset: point(px(0.), px(18.)),
        blur_radius: px(44.),
        spread_radius: px(0.),
        inset: false,
    }]
}

fn file_count_label(count: usize) -> String {
    if count == 1 {
        "1 arquivo".into()
    } else {
        format!("{count} arquivos")
    }
}

/// Pílula compacta exibida no canto superior direito quando o card está minimizado.
pub fn diff_pill_view(
    status: &WorkspaceStatus,
    diff_rows: &[DiffRow],
    project: Option<&str>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let count = status.changes.len();
    let (added, removed, _) = diff_stats(diff_rows);
    let noun = if count == 1 {
        "alteração"
    } else {
        "alterações"
    };

    div()
        .id("diff-card-pill")
        .flex()
        .items_center()
        .gap(px(7.))
        .pl(px(10.))
        .pr(px(12.))
        .py(px(6.))
        .rounded_full()
        .bg(rgb(theme.raise))
        .border_1()
        .border_color(rgb(theme.focus))
        .shadow(glow())
        .cursor_pointer()
        .text_size(px(12.))
        .hover(|b| b.bg(rgb(theme.hover)))
        .on_click(cx.listener(|this, _, _, cx| {
            this.toggle_diff_card_minimized(cx);
        }))
        .child(icon("branch", 13., theme.acc))
        .children(project.map(|name| project_tag(name, theme)))
        .child(if count == 0 {
            "Git".to_owned()
        } else {
            format!("{count} {noun}")
        })
        .when(added > 0 || removed > 0, |p| {
            p.child(div().text_color(rgb(theme.mut_)).child("·")).child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .font_family(MONO_FONT)
                    .text_size(px(11.))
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
        })
        .into_any_element()
}

/// `#projeto` no card: diz de qual repositório são as alterações.
fn project_tag(name: &str, theme: Theme) -> gpui_kit::Div {
    div()
        .debug_selector(|| "diff-card-project".into())
        .min_w_0()
        .truncate()
        .max_w(px(150.))
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(theme.acc))
        .child(format!("#{name}"))
}

/// Card expandido de Alterações Git, com os arquivos pendentes e CTA para o Modal amplo.
#[allow(clippy::too_many_arguments)]
pub fn diff_card_view(
    status: &WorkspaceStatus,
    diff_rows: &[DiffRow],
    anim: u64,
    actions: Option<AnyElement>,
    project: Option<&str>,
    composing: bool,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let count = status.changes.len();
    let (added, removed, per_file) = diff_stats(diff_rows);
    let branch = status.branch.as_deref().unwrap_or("HEAD");
    let mut subtitle = format!("{branch} · {}", file_count_label(count));
    match status.unpushed_commits {
        0 => {}
        1 => subtitle.push_str(" · 1 commit sem push"),
        n => subtitle.push_str(&format!(" · {n} commits sem push")),
    }

    let header = div()
        .flex()
        .items_center()
        .gap(px(11.))
        .pl(px(14.))
        .pr(px(10.))
        .pt(px(12.))
        .pb(px(10.))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(28.))
                .rounded(px(9.))
                .bg(rgb(theme.raise))
                .border_1()
                .border_color(rgb(theme.line))
                .child(icon("branch", 14., theme.acc)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme.fg))
                                .child("Alterações"),
                        )
                        .children(project.map(|name| project_tag(name, theme).flex_1()))
                        .when(added > 0 || removed > 0, |r| {
                            r.child(
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap(px(5.))
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.5))
                                    .when(added > 0, |s| {
                                        s.child(
                                            div()
                                                .text_color(rgb(theme.ok))
                                                .child(format!("+{added}")),
                                        )
                                    })
                                    .when(removed > 0, |s| {
                                        s.child(
                                            div()
                                                .text_color(rgb(theme.bad))
                                                .child(format!("-{removed}")),
                                        )
                                    }),
                            )
                        }),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.))
                        .text_color(rgb(theme.mut_))
                        .child(subtitle),
                ),
        )
        .child(
            div()
                .id("diff-card-min")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(24.))
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|b| b.bg(rgb(theme.raise)))
                .child(icon("minus", 13., theme.mut_))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_diff_card_minimized(cx);
                })),
        );

    let rows: Vec<AnyElement> = status
        .changes
        .iter()
        .enumerate()
        .map(|(idx, ch)| {
            let path = ch.path.clone();
            let (fname, dir_opt) = split_path(&ch.path);
            let (fg_color, bg_tint) = status_colors(&ch.status, theme);
            let (f_add, f_del) = per_file.get(&ch.path).copied().unwrap_or((0, 0));

            div()
                .id(SharedString::from(format!("diff-card-file-{idx}")))
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .py(px(6.))
                .rounded(px(9.))
                .cursor_pointer()
                .hover(|b| b.bg(rgba(0xffffff0a)))
                .active(|b| b.opacity(0.8))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_diff_modal(Some(path.clone()), cx);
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
                                .font_weight(FontWeight::MEDIUM)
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
                                .text_size(px(10.5))
                                .text_color(rgb(theme.mut_))
                                .child(dir.to_owned())
                        })),
                )
                .when(ch.unpushed, |r| {
                    r.child(
                        div()
                            .flex_none()
                            .px(px(6.))
                            .rounded_full()
                            .border_1()
                            .border_color(rgb(theme.focus))
                            .text_size(px(10.))
                            .text_color(rgb(theme.mut_))
                            .child("sem push"),
                    )
                })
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
                .into_any_element()
        })
        .collect();

    // Com ações logo abaixo, o espaço entre os botões fica igual ao entre eles.
    let gap_below = if actions.is_some() { 6. } else { 10. };
    let footer = div().px(px(10.)).pt(px(4.)).pb(px(gap_below)).child(
        div()
            .id("diff-card-review-btn")
            .flex()
            .items_center()
            .justify_center()
            .w_full()
            .h(px(32.))
            .rounded(px(9.))
            .bg(rgb(theme.acc))
            .text_color(rgb(if theme.dark { 0x0b0c10 } else { 0xffffff }))
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .hover(|b| b.opacity(0.9))
            .active(|b| b.opacity(0.8))
            .on_click(cx.listener(|this, _, _, cx| {
                this.open_diff_modal(None, cx);
            }))
            .child("Revisar alterações"),
    );
    let empty = status.changes.is_empty();

    let body = div()
        .flex()
        .flex_col()
        .rounded(px(15.))
        .overflow_hidden()
        .when(theme.dark, |b| {
            b.bg(linear_gradient(
                180.,
                linear_color_stop(rgb(0x14171f), 0.),
                linear_color_stop(rgb(0x0b0c10), 1.),
            ))
        })
        .when(!theme.dark, |b| b.bg(rgb(theme.pane)))
        .child(header)
        .child(div().h(px(1.)).w_full().bg(rgb(theme.line)))
        .when(!empty, |b| {
            b.child(
                div()
                    .id("diff-card-list")
                    // Com o formulário aberto, a lista cede altura para os botões.
                    .max_h(px(if composing { 110. } else { 264. }))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .px(px(6.))
                    .py(px(6.))
                    .gap(px(1.))
                    .children(rows),
            )
            .child(footer)
        })
        .when(empty, |b| b.child(div().h(px(8.))))
        .children(actions);

    let card = div()
        .w(px(CARD_WIDTH))
        .p(px(1.))
        .rounded(px(16.))
        .bg(linear_gradient(
            160.,
            linear_color_stop(rgb(theme.focus), 0.),
            linear_color_stop(rgb(theme.line), 0.6),
        ))
        .shadow(glow())
        .child(body);

    div()
        .flex_none()
        .overflow_hidden()
        .child(card)
        .with_animation(
            SharedString::from(format!("diff-card-{anim}")),
            motion::anim(motion::DURATION_MS),
            move |el, delta| el.w(px(CARD_WIDTH * delta)).opacity(delta),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::diff_stats;
    use crate::blocks::review::{DiffKind, DiffRow};

    #[::core::prelude::v1::test]
    fn diff_stats_computes_totals_and_per_file_counts() {
        let rows = vec![
            DiffRow::FileHeader {
                path: "src/a.rs".into(),
                added: 4,
                removed: 1,
            },
            DiffRow::Hunk("L1".into()),
            DiffRow::Line {
                kind: DiffKind::Add,
                line_no: Some(1),
                text: "let x = 1;".into(),
            },
            DiffRow::FileHeader {
                path: "src/b.rs".into(),
                added: 2,
                removed: 5,
            },
            DiffRow::FileHeader {
                path: "src/a.rs".into(),
                added: 1,
                removed: 2,
            },
        ];

        let (total_added, total_removed, per_file) = diff_stats(&rows);
        assert_eq!(total_added, 7);
        assert_eq!(total_removed, 8);
        assert_eq!(per_file.get("src/a.rs"), Some(&(5, 3)));
        assert_eq!(per_file.get("src/b.rs"), Some(&(2, 5)));
        assert_eq!(per_file.get("src/missing.rs"), None);
    }

    #[::core::prelude::v1::test]
    fn diff_stats_handles_empty_rows() {
        let (total_added, total_removed, per_file) = diff_stats(&[]);
        assert_eq!(total_added, 0);
        assert_eq!(total_removed, 0);
        assert!(per_file.is_empty());
    }
}
