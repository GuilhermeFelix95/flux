//! Arranjo da janela: sidebar, abas e painéis.

use flux_protocol::Workspace;
use gpui_kit::component::{Theme as KitTheme, ThemeMode, tooltip::Tooltip};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    blocks::terminal::terminal,
    components::{icon, icon_button, row, square, state_glyph},
    keys::{self, Key},
    state::Store,
    theme::{DARK, LIGHT, LINE_HEIGHT, Theme, UI_FONT, UI_SIZE},
};

pub const TERMINAL_CONTEXT: &str = "Terminal";

pub struct Shell {
    store: Entity<Store>,
    theme: Theme,
    focus: FocusHandle,
    /// Sobra de rolagem menor que uma linha.
    scroll: f32,
    collapsed: bool,
    inbox_open: bool,
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = cx.new(Store::new);
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        KitTheme::change(ThemeMode::Dark, Some(window), cx);
        Self {
            store,
            theme: DARK,
            focus,
            scroll: 0.,
            collapsed: false,
            inbox_open: false,
        }
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.theme = if self.theme.dark { LIGHT } else { DARK };
        let mode = if self.theme.dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        KitTheme::change(mode, Some(window), cx);
        cx.notify();
    }

    fn add_project(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Adicionar repositório".into()),
        });
        let store = self.store.clone();
        cx.spawn(async move |_, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                store.update(cx, |store, _| store.add_project(path));
            }
        })
        .detach();
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let mods = stroke.modifiers;
        if mods.platform {
            return;
        }
        if mods.control && mods.shift {
            match stroke.key.as_str() {
                "t" => return self.store.update(cx, |s, _| s.new_terminal()),
                "d" => return self.store.update(cx, |s, cx| s.toggle_split(cx)),
                "w" => {
                    return self.store.update(cx, |s, cx| {
                        if let Some(id) = s.focused.clone() {
                            s.close_terminal(&id, cx);
                        }
                    });
                }
                _ => {}
            }
        }
        let Some(id) = self.store.read(cx).focused.clone() else {
            return;
        };
        let Some(screen) = self.store.read(cx).screens.get(&id) else {
            return;
        };
        let (app_cursor, bracketed, alt) =
            (screen.app_cursor, screen.bracketed_paste, screen.alt_screen);
        let page = screen.lines.len() as i32 - 1;

        if mods.shift && !alt && matches!(stroke.key.as_str(), "pageup" | "pagedown") {
            let lines = if stroke.key == "pageup" { page } else { -page };
            self.store.update(cx, |s, _| s.scroll(&id, lines));
        } else {
            let bytes = if mods.control && mods.shift && stroke.key == "v" {
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .map(|text| keys::paste(&text, bracketed))
            } else {
                keys::encode(
                    &Key {
                        key: &stroke.key,
                        text: stroke.key_char.as_deref(),
                        control: mods.control,
                        alt: mods.alt,
                        shift: mods.shift,
                    },
                    app_cursor,
                )
            };
            let Some(bytes) = bytes else {
                return;
            };
            self.store.update(cx, |s, _| s.input(&id, &bytes));
        }
        cx.stop_propagation();
    }

    fn on_scroll(&mut self, id: &str, event: &ScrollEvent, cx: &mut Context<Self>) {
        let line = px(LINE_HEIGHT);
        self.scroll += event.delta.pixel_delta(line).y / line;
        let lines = self.scroll.trunc() as i32;
        if lines == 0 {
            return;
        }
        self.scroll -= lines as f32;
        self.store.update(cx, |store, _| {
            let Some(screen) = store.screens.get(id) else {
                return;
            };
            if !screen.alt_screen {
                return store.scroll(id, lines);
            }
            // Em tela cheia (less, vim) a roda vira setas.
            let key = match (lines > 0, screen.app_cursor) {
                (true, false) => "\x1b[A",
                (true, true) => "\x1bOA",
                (false, false) => "\x1b[B",
                (false, true) => "\x1bOB",
            };
            let bytes = key.repeat(lines.unsigned_abs().min(50) as usize);
            store.input(id, bytes.as_bytes());
        });
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let wide = !self.collapsed;
        let store = self.store.read(cx);
        let label = |text: String| div().flex_1().overflow_hidden().text_ellipsis().child(text);

        let workspaces: Vec<_> = store
            .workspaces
            .iter()
            .map(|w| {
                let name = workspace_name(store, w);
                let id = w.id.clone();
                let target = self.store.clone();
                let selected = store.workspace.as_ref() == Some(&w.id);
                let state = store.workspace_state(&w.id);
                row(SharedString::from(w.id.clone()), theme, selected)
                    .on_click(move |_, _, cx| {
                        target.update(cx, |s, cx| s.select_workspace(Some(id.clone()), cx))
                    })
                    .child(square(&name))
                    .when(wide, |row| {
                        row.child(label(name)).children(state_glyph(theme, state))
                    })
            })
            .collect();
        let loose = store.terminals.iter().any(|t| t.workspace_id.is_none());
        let target = self.store.clone();
        let loose_row = (loose && !workspaces.is_empty()).then(|| {
            row("loose", theme, store.workspace.is_none())
                .on_click(move |_, _, cx| target.update(cx, |s, cx| s.select_workspace(None, cx)))
                .child(icon("folder", 15., theme.mut_))
                .when(wide, |row| row.child(label("Sem workspace".into())))
        });
        let agents: Vec<_> = store
            .terminals
            .iter()
            .map(|t| {
                let selected = store.focused.as_ref() == Some(&t.id);
                let id = t.id.clone();
                let target = self.store.clone();
                row(
                    SharedString::from(format!("agent-{}", t.id)),
                    theme,
                    selected,
                )
                .on_click(move |_, _, cx| target.update(cx, |s, cx| s.select_terminal(&id, cx)))
                .child(icon("term", 15., theme.mut_))
                .when(wide, |row| {
                    row.child(label(t.title.clone()))
                        .children(state_glyph(theme, t.state))
                })
            })
            .collect();

        let pending = store.inbox().next().is_some();
        let bell = icon_button("bell", theme, "bell", "Inbox")
            .relative()
            .on_click(cx.listener(|this, _, _, cx| {
                this.inbox_open = !this.inbox_open;
                cx.notify();
            }))
            .when(pending, |bell| {
                bell.child(
                    div()
                        .absolute()
                        .top(px(3.))
                        .right(px(3.))
                        .size(px(7.))
                        .rounded_full()
                        .bg(rgb(theme.warn)),
                )
            });
        let toggle = icon_button("collapse", theme, "side", "Recolher barra lateral").on_click(
            cx.listener(|this, _, _, cx| {
                this.collapsed = !this.collapsed;
                this.inbox_open = false;
                cx.notify();
            }),
        );
        let brand = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .mb_2()
            .when(!wide, |brand| brand.flex_col())
            .when(wide, |brand| {
                brand.child(
                    div()
                        .flex_1()
                        .pl_2()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Flux"),
                )
            })
            .child(bell)
            .child(toggle);

        let (dot, status) = if store.connected {
            (theme.ok, "Daemon ativo")
        } else {
            (theme.warn, "Reconectando")
        };
        let foot = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .mt_2()
            .when(!wide, |foot| foot.flex_col().gap_2())
            .child(
                div()
                    .id("daemon")
                    .flex()
                    .items_center()
                    .gap_2()
                    .pl_2()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.warn))
                    .tooltip(move |window, cx| Tooltip::new(status).build(window, cx))
                    .child(div().size(px(7.)).rounded_full().bg(rgb(dot)))
                    .when(wide && !store.connected, |daemon| daemon.child(status)),
            )
            .child(
                icon_button(
                    "theme",
                    theme,
                    if theme.dark { "sun" } else { "moon" },
                    "Alternar tema",
                )
                .on_click(cx.listener(|this, _, window, cx| this.toggle_theme(window, cx))),
            );

        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(if wide { 212. } else { 48. }))
            .h_full()
            .p_2()
            .child(brand)
            .child(
                div()
                    .id("sidebar")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .gap(px(2.))
                    .overflow_y_scroll()
                    .children(workspaces)
                    .children(loose_row)
                    .child(
                        row("add-project", theme, false)
                            .tooltip(|window, cx| {
                                Tooltip::new("Adicionar repositório").build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.add_project(cx)))
                            .child(icon("plus", 15., theme.mut_)),
                    )
                    .when(!agents.is_empty(), |side| {
                        side.child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_none()
                                .gap(px(2.))
                                .mt_auto()
                                .pt_2()
                                .border_t_1()
                                .border_color(rgb(theme.line))
                                .children(agents),
                        )
                    }),
            )
            .child(foot)
    }

    /// Lista flutuante do que pede atenção.
    fn inbox(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let store = self.store.read(cx);
        let rows: Vec<_> = store
            .inbox()
            .map(|t| {
                let id = t.id.clone();
                row(SharedString::from(format!("inbox-{}", t.id)), theme, false)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.inbox_open = false;
                        this.store.update(cx, |s, cx| s.select_terminal(&id, cx));
                        cx.notify();
                    }))
                    .children(state_glyph(theme, t.state))
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(t.title.clone()),
                    )
            })
            .collect();
        let empty = rows.is_empty();
        div()
            .id("inbox")
            .occlude()
            .absolute()
            .left(px(8.))
            .top(px(44.))
            .w(px(260.))
            .p(px(6.))
            .rounded(px(10.))
            .bg(rgb(theme.pane))
            .border_1()
            .border_color(rgb(theme.line))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.inbox_open = false;
                cx.notify();
            }))
            .children(rows)
            .when(empty, |list| {
                list.child(
                    div()
                        .p_2()
                        .text_color(rgb(theme.mut_))
                        .child("Nada pendente"),
                )
            })
    }

    fn tabs(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let store = self.store.read(cx);
        let visible = store.visible();
        let tabs: Vec<_> = store
            .tabs()
            .into_iter()
            .map(|t| {
                let on = visible.contains(&t.id);
                let id = t.id.clone();
                let target = self.store.clone();
                div()
                    .id(SharedString::from(format!("tab-{}", t.id)))
                    .flex()
                    .items_center()
                    .gap_2()
                    .max_w(px(220.))
                    .h(px(30.))
                    .px(px(11.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .when(on, |tab| tab.bg(rgb(theme.raise)))
                    .when(!on, |tab| {
                        tab.text_color(rgb(theme.mut_))
                            .hover(|tab| tab.bg(rgb(theme.hover)))
                    })
                    .on_click(move |_, _, cx| target.update(cx, |s, cx| s.select_terminal(&id, cx)))
                    .child(icon("term", 14., theme.mut_))
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(t.title.clone()),
                    )
                    .children(state_glyph(theme, t.state))
            })
            .collect();

        let client_decorations = matches!(window.window_decorations(), Decorations::Client { .. });
        let new = self.store.clone();
        let split = self.store.clone();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .h(px(48.))
            .children(tabs)
            .child(
                icon_button("new-tab", theme, "plus", "Novo terminal  Ctrl+Shift+T")
                    .on_click(move |_, _, cx| new.update(cx, |s, _| s.new_terminal())),
            )
            // O vazio entre as abas e os botões arrasta a janela.
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move()),
            )
            .child(
                icon_button("split", theme, "split", "Dividir ou unir  Ctrl+Shift+D")
                    .when(store.split, |button| button.bg(rgb(theme.raise)))
                    .on_click(move |_, _, cx| split.update(cx, |s, cx| s.toggle_split(cx))),
            )
            .when(client_decorations, |bar| {
                bar.child(
                    icon_button("minimize", theme, "minus", "Minimizar")
                        .on_click(|_, window, _| window.minimize_window()),
                )
                .child(
                    icon_button("maximize", theme, "square", "Maximizar")
                        .on_click(|_, window, _| window.zoom_window()),
                )
                .child(
                    icon_button("quit", theme, "x", "Fechar janela")
                        .on_click(|_, window, _| window.remove_window()),
                )
            })
    }

    fn panes(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let store = self.store.read(cx);
        let area = div().flex().flex_1().min_h_0().gap_2();

        let panes: Vec<_> = store
            .visible()
            .into_iter()
            .filter_map(|id| store.terminals.iter().find(|t| t.id == id).cloned())
            .collect();
        if panes.is_empty() {
            let has_projects = !store.workspaces.is_empty();
            let (name, tip, caption) = if has_projects {
                ("term", "Novo terminal", "Nenhum terminal neste workspace")
            } else {
                ("folder", "Adicionar repositório", "Nenhum projeto aberto")
            };
            return area.items_center().justify_center().child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(
                        icon_button("empty-action", theme, name, tip)
                            .size(px(44.))
                            .border_1()
                            .border_color(rgb(theme.line))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if has_projects {
                                    this.store.update(cx, |s, _| s.new_terminal());
                                } else {
                                    this.add_project(cx);
                                }
                            })),
                    )
                    .child(div().text_color(rgb(theme.mut_)).child(caption)),
            );
        }
        let focused = store.focused.clone();
        area.children(panes.into_iter().map(|info| {
            let on = focused.as_ref() == Some(&info.id);
            let id = info.id.clone();
            let scroll_id = info.id.clone();
            let exit = info.exit_code.map(|code| format!("saiu com {code}"));
            let place = store
                .workspaces
                .iter()
                .find(|w| Some(&w.id) == info.workspace_id.as_ref())
                .map(|w| match &w.branch {
                    Some(branch) => format!("{} / {branch}", workspace_name(store, w)),
                    None => workspace_name(store, w),
                })
                .unwrap_or_else(|| info.cwd.clone());
            let close = info.id.clone();
            div()
                .id(SharedString::from(format!("pane-{}", info.id)))
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .rounded(px(10.))
                .border_1()
                .border_color(rgb(if on { theme.focus } else { theme.line }))
                .overflow_hidden()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.focus.focus(window, cx);
                        this.store.update(cx, |s, cx| s.select_terminal(&id, cx));
                    }),
                )
                .on_scroll(
                    cx.listener(move |this, event, _, cx| this.on_scroll(&scroll_id, event, cx)),
                )
                .bg(rgb(theme.pane))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(10.))
                        .h(px(38.))
                        .pl_3()
                        .pr(px(6.))
                        .whitespace_nowrap()
                        .child(
                            div()
                                .max_w(px(260.))
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(info.title.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(rgb(theme.mut_))
                                .child(place),
                        )
                        .children(exit.map(|text| div().text_color(rgb(theme.mut_)).child(text)))
                        .child(
                            icon_button(
                                SharedString::from(format!("close-{}", info.id)),
                                theme,
                                "x",
                                "Fechar terminal  Ctrl+Shift+W",
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.store.update(cx, |s, cx| s.close_terminal(&close, cx));
                                },
                            )),
                        ),
                )
                .child(div().flex_1().min_h_0().p_3().child(terminal(
                    self.store.clone(),
                    info.id,
                    theme,
                    on,
                )))
        }))
    }
}

fn workspace_name(store: &Store, workspace: &Workspace) -> String {
    let project = store.projects.iter().find(|p| p.id == workspace.project_id);
    match project {
        Some(project) if !workspace.is_worktree => project.name.clone(),
        _ => workspace.name.clone(),
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let error = self.store.read(cx).error.clone();
        div()
            .relative()
            .flex()
            .size_full()
            .bg(rgb(theme.bg))
            .text_color(rgb(theme.fg))
            .font_family(UI_FONT)
            .text_size(px(UI_SIZE))
            .key_context(TERMINAL_CONTEXT)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .child(self.sidebar(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .pr_2()
                    .pb_2()
                    .child(self.tabs(window, cx))
                    .child(self.panes(cx))
                    .children(error.map(|error| {
                        div()
                            .flex_none()
                            .pt_1()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(rgb(theme.bad))
                            .child(error)
                    })),
            )
            .when(self.inbox_open, |root| root.child(self.inbox(cx)))
    }
}
