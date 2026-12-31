//! Command Palette (`Ctrl+K`) estilo Raycast/Linear: Comandos, Workspaces, Abas e Arquivos.

use flux_protocol::tr;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    components::icon,
    motion,
    shell::Shell,
    state::{Store, format_shortcut_label},
    theme::Theme,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteAction {
    NewChat,
    NewTerminal,
    ToggleSplit,
    ToggleReview,
    ToggleSidebar,
    OpenSettings,
    OpenUsage,
    ToggleTheme,
    NewWorktree(String),
    AddProject,
    SelectWorkspace(String),
    SelectTab(String),
    OpenFile(String),
    OpenPluginBlock {
        plugin_id: String,
        block_id: String,
    },
    ExecPluginCommand {
        plugin_id: String,
        command_id: String,
    },
}

#[derive(Clone, Debug)]
pub struct PaletteItem {
    pub group: &'static str,
    pub title: String,
    pub subtitle: Option<String>,
    pub icon: &'static str,
    pub shortcut: Option<String>,
    pub action: PaletteAction,
}

fn matches_query(haystack: &str, terms: &[String]) -> Option<u8> {
    if terms.is_empty() {
        return Some(1);
    }
    let lower = haystack.to_lowercase();
    if !terms.iter().all(|t| lower.contains(t.as_str())) {
        return None;
    }
    if lower.starts_with(terms[0].as_str()) {
        Some(0)
    } else {
        Some(1)
    }
}

/// Monta a lista filtrada de itens da Command Palette.
/// Com busca vazia: Comandos, Workspaces e Abas. Ao digitar: inclui também Arquivos do workspace.
pub fn build_palette_items(store: &Store, query: &str) -> Vec<PaletteItem> {
    let terms: Vec<String> = query.split_whitespace().map(|s| s.to_lowercase()).collect();
    let mut out = Vec::new();

    // 1. Comandos do Flux
    let mut commands = vec![
        PaletteItem {
            group: tr!("Comandos", "Commands"),
            title: tr!("Nova conversa", "New chat").into(),
            subtitle: Some(
                tr!(
                    "Abrir novo chat com agente",
                    "Open a new chat with the agent"
                )
                .into(),
            ),
            icon: "plus",
            shortcut: Some("Ctrl+Shift+T".into()),
            action: PaletteAction::NewChat,
        },
        PaletteItem {
            group: tr!("Comandos", "Commands"),
            title: tr!("Novo terminal", "New terminal").into(),
            subtitle: Some(
                tr!(
                    "Abrir shell interativo no workspace",
                    "Open an interactive shell in the workspace"
                )
                .into(),
            ),
            icon: "term",
            shortcut: None,
            action: PaletteAction::NewTerminal,
        },
        PaletteItem {
            group: tr!("Comandos", "Commands"),
            title: tr!("Dividir ou unir painéis", "Split or join panels").into(),
            subtitle: None,
            icon: "split",
            shortcut: Some("Ctrl+Shift+D".into()),
            action: PaletteAction::ToggleSplit,
        },
        PaletteItem {
            group: tr!("Comandos", "Commands"),
            title: tr!("Alternar painel de Arquivos", "Toggle Files panel").into(),
            subtitle: Some(tr!("Arquivos e plugins", "Files and plugins").into()),
            icon: "side-right",
            shortcut: Some("Ctrl+B".into()),
            action: PaletteAction::ToggleReview,
        },
        PaletteItem {
            group: tr!("Comandos", "Commands"),
            title: tr!("Alternar barra lateral", "Toggle sidebar").into(),
            subtitle: None,
            icon: "side",
            shortcut: Some("Ctrl+\\".into()),
            action: PaletteAction::ToggleSidebar,
        },
        PaletteItem {
            group: tr!("Comandos", "Commands"),
            title: tr!("Uso e Quotas", "Usage and Quotas").into(),
            subtitle: Some(
                tr!(
                    "Limites reais 5h e semanal das CLIs",
                    "Actual 5h and weekly CLI limits"
                )
                .into(),
            ),
            icon: "usage",
            shortcut: Some("Ctrl+U".into()),
            action: PaletteAction::OpenUsage,
        },
        PaletteItem {
            group: tr!("Comandos", "Commands"),
            title: tr!("Configurações", "Settings").into(),
            subtitle: Some(
                tr!(
                    "Aparência, provedores e contas",
                    "Appearance, providers and accounts"
                )
                .into(),
            ),
            icon: "settings",
            shortcut: Some("Ctrl+,".into()),
            action: PaletteAction::OpenSettings,
        },
        PaletteItem {
            group: tr!("Comandos", "Commands"),
            title: tr!("Alternar tema claro/escuro", "Toggle light/dark theme").into(),
            subtitle: None,
            icon: "sun",
            shortcut: None,
            action: PaletteAction::ToggleTheme,
        },
        PaletteItem {
            group: tr!("Comandos", "Commands"),
            title: tr!("Adicionar repositório", "Add repository").into(),
            subtitle: None,
            icon: "folder",
            shortcut: None,
            action: PaletteAction::AddProject,
        },
    ];
    if let Some(ws_id) = &store.workspace
        && let Some(ws) = store.workspaces.iter().find(|w| &w.id == ws_id)
    {
        commands.insert(
            4,
            PaletteItem {
                group: tr!("Comandos", "Commands"),
                title: tr!("Nova worktree Git", "New Git worktree").into(),
                subtitle: Some(
                    tr!(
                        "Criar cópia isolada em nova branch",
                        "Create an isolated copy in a new branch"
                    )
                    .into(),
                ),
                icon: "branch",
                shortcut: None,
                action: PaletteAction::NewWorktree(ws.project_id.clone()),
            },
        );
    }
    for item in commands {
        let hay = match &item.subtitle {
            Some(sub) => format!("{} {sub}", item.title),
            None => item.title.clone(),
        };
        if matches_query(&hay, &terms).is_some() {
            out.push(item);
        }
    }

    // 2. Workspaces e Worktrees
    for ws in &store.workspaces {
        let proj = store.projects.iter().find(|p| p.id == ws.project_id);
        let title = match proj {
            Some(p) if !ws.is_worktree => p.name.clone(),
            _ => ws.name.clone(),
        };
        let sub = ws.branch.clone().or_else(|| {
            if ws.is_worktree {
                Some("Worktree".into())
            } else {
                None
            }
        });
        let hay = match &sub {
            Some(s) => format!("{title} {s}"),
            None => title.clone(),
        };
        if matches_query(&hay, &terms).is_some() {
            out.push(PaletteItem {
                group: "Workspaces",
                title,
                subtitle: sub,
                icon: if ws.is_worktree { "branch" } else { "folder" },
                shortcut: None,
                action: PaletteAction::SelectWorkspace(ws.id.clone()),
            });
        }
    }

    // 3. Abas e Conversas abertas
    for tab in store.all_tabs() {
        if matches_query(&tab.title, &terms).is_some() {
            out.push(PaletteItem {
                group: tr!("Abas", "Tabs"),
                title: tab.title,
                subtitle: Some(
                    if tab.plugin {
                        "Plugin"
                    } else if tab.chat {
                        "Chat"
                    } else {
                        "Terminal"
                    }
                    .into(),
                ),
                icon: if tab.plugin {
                    "settings"
                } else if tab.chat {
                    "agent"
                } else {
                    "term"
                },
                shortcut: None,
                action: PaletteAction::SelectTab(tab.id),
            });
        }
    }

    // 4. Plugins (blocos e comandos dos plugins ativos)
    for plugin in &store.plugins {
        if plugin.state == flux_protocol::PluginState::Disabled {
            continue;
        }
        for blk in &plugin.blocks {
            let hay = format!("{} {}", blk.title, plugin.name);
            if matches_query(&hay, &terms).is_some() {
                let shortcut = plugin
                    .keybindings
                    .iter()
                    .find(|kb| {
                        kb.block.as_deref() == Some(blk.id.as_str())
                            && !plugin
                                .keybinding_conflicts
                                .iter()
                                .any(|c| c.keys == kb.keys)
                    })
                    .map(|kb| format_shortcut_label(&kb.keys));
                out.push(PaletteItem {
                    group: "Plugins",
                    title: blk.title.clone(),
                    subtitle: Some(plugin.name.clone()),
                    icon: if blk.kind == "tui" {
                        "term"
                    } else {
                        "settings"
                    },
                    shortcut,
                    action: PaletteAction::OpenPluginBlock {
                        plugin_id: plugin.id.clone(),
                        block_id: blk.id.clone(),
                    },
                });
            }
        }
        for cmd in &plugin.commands {
            let hay = format!("{} {}", cmd.title, plugin.name);
            if matches_query(&hay, &terms).is_some() {
                let shortcut = plugin
                    .keybindings
                    .iter()
                    .find(|kb| {
                        kb.command.as_deref() == Some(cmd.id.as_str())
                            && !plugin
                                .keybinding_conflicts
                                .iter()
                                .any(|c| c.keys == kb.keys)
                    })
                    .map(|kb| format_shortcut_label(&kb.keys));
                out.push(PaletteItem {
                    group: "Plugins",
                    title: cmd.title.clone(),
                    subtitle: Some(plugin.name.clone()),
                    icon: "settings",
                    shortcut,
                    action: PaletteAction::ExecPluginCommand {
                        plugin_id: plugin.id.clone(),
                        command_id: cmd.id.clone(),
                    },
                });
            }
        }
    }

    // 4. Arquivos do workspace (somente quando há busca digitada)
    if !terms.is_empty() {
        let mut matched_files: Vec<(u8, &String)> = store
            .ws_files
            .iter()
            .filter_map(|path| matches_query(path, &terms).map(|rank| (rank, path)))
            .collect();
        matched_files.sort_by_key(|(rank, _)| *rank);
        for (_, path) in matched_files.into_iter().take(12) {
            let (fname, dir) = match path.rsplit_once('/') {
                Some((d, f)) => (f.to_owned(), Some(d.to_owned())),
                None => (path.clone(), None),
            };
            out.push(PaletteItem {
                group: tr!("Arquivos", "Files"),
                title: fname,
                subtitle: dir,
                icon: "diff",
                shortcut: None,
                action: PaletteAction::OpenFile(path.clone()),
            });
        }
    }

    out
}

#[allow(clippy::too_many_arguments)]
pub fn palette_modal(
    items: &[PaletteItem],
    selected_idx: usize,
    input: &Entity<InputState>,
    palette_anim: u64,
    closing: bool,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let mut rows: Vec<AnyElement> = Vec::new();
    let mut last_group: Option<&'static str> = None;

    for (idx, item) in items.iter().enumerate() {
        if last_group != Some(item.group) {
            last_group = Some(item.group);
            rows.push(
                div()
                    .px(px(10.))
                    .pt(px(if idx == 0 { 4. } else { 10. }))
                    .pb(px(4.))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme.mut_))
                    .child(item.group)
                    .into_any_element(),
            );
        }
        let active = idx == selected_idx;
        let action = item.action.clone();
        rows.push(
            div()
                .id(SharedString::from(format!("pal-item-{idx}")))
                .flex()
                .items_center()
                .gap(px(10.))
                .h(px(36.))
                .px(px(10.))
                .rounded(px(crate::theme::radius::MD))
                .cursor_pointer()
                .bg(rgb(if active { theme.raise } else { theme.pane }))
                .border_1()
                .border_color(rgb(if active { theme.line } else { theme.pane }))
                .hover(|b| b.bg(rgb(theme.hover)))
                .active(|b| b.opacity(0.8))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.run_palette_action(action.clone(), window, cx);
                }))
                .child(icon(
                    item.icon,
                    14.,
                    if active { theme.acc } else { theme.mut_ },
                ))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_baseline()
                        .gap(px(8.))
                        .overflow_hidden()
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(12.5))
                                .font_weight(if active {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(rgb(theme.fg))
                                .child(item.title.clone()),
                        )
                        .children(item.subtitle.as_ref().map(|sub| {
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(11.))
                                .text_color(rgb(theme.mut_))
                                .child(sub.clone())
                        })),
                )
                .children(item.shortcut.as_ref().map(|sc| {
                    div()
                        .flex_none()
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(crate::theme::radius::SM))
                        .bg(rgb(theme.hover))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .text_size(px(10.5))
                        .text_color(rgb(theme.mut_))
                        .child(sc.clone())
                }))
                .into_any_element(),
        );
    }

    let empty = items.is_empty();
    let anim_id = SharedString::from(if closing {
        format!("palette-modal-close-{palette_anim}")
    } else {
        format!("palette-modal-open-{palette_anim}")
    });

    div()
        .id("palette-backdrop")
        .occlude()
        .absolute()
        .inset_0()
        .flex()
        .items_start()
        .justify_center()
        .pt(px(76.))
        .bg(rgba(if theme.dark { 0x000000a6 } else { 0x0c111d55 }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.close_palette(cx);
            }),
        )
        .child(
            div()
                .id("palette-card")
                .flex()
                .flex_col()
                .w(px(540.))
                .max_h(px(420.))
                .rounded(px(crate::theme::radius::XL))
                .bg(rgb(theme.pane))
                .border_1()
                .border_color(rgb(theme.line))
                .shadow_lg()
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .h(px(46.))
                        .px(px(14.))
                        .border_b_1()
                        .border_color(rgb(theme.line))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(input).appearance(false)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(crate::theme::radius::SM))
                                .bg(rgb(theme.hover))
                                .border_1()
                                .border_color(rgb(theme.line))
                                .text_size(px(10.5))
                                .text_color(rgb(theme.mut_))
                                .child("Esc"),
                        ),
                )
                .child(
                    div()
                        .id("palette-list")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p(px(8.))
                        .child(div().flex().flex_col().gap(px(2.)).children(rows))
                        .when(empty, |box_| {
                            box_.child(
                                div()
                                    .py_6()
                                    .text_center()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme.mut_))
                                    .child(tr!(
                                        "Nenhum resultado encontrado.",
                                        "No results found."
                                    )),
                            )
                        }),
                )
                .with_animation(
                    anim_id,
                    motion::anim(motion::OVERLAY_MS),
                    move |el, delta| {
                        if closing {
                            el.opacity(1.0 - delta).mt(px(14.0 * delta))
                        } else {
                            el.opacity(delta).mt(px(14.0 * (1.0 - delta)))
                        }
                    },
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn matches_multi_term_queries_and_ranks_prefix() {
        let terms: Vec<String> = "alt arq".split_whitespace().map(str::to_owned).collect();
        assert_eq!(matches_query("Arquivos e plugins", &terms), None);
        assert_eq!(
            matches_query("Alternar painel de Arquivos", &terms),
            Some(0)
        );
        assert_eq!(matches_query("Painel: Alternar Arquivos", &terms), Some(1));
        assert_eq!(matches_query("Configurações", &terms), None);
    }
}
