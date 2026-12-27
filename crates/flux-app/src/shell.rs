//! Arranjo da janela: sidebar, abas, painéis e barra de status.

use flux_protocol::TerminalInfo;
use gpui_kit::component::{Theme as KitTheme, ThemeMode};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    blocks::terminal::terminal,
    components::{chip, heading, row, square, state_label},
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
        let store = self.store.read(cx);
        let muted = |text: String| {
            div()
                .ml_auto()
                .text_size(px(11.5))
                .text_color(rgb(theme.mut_))
                .child(text)
        };
        let label = |text: String| div().overflow_hidden().text_ellipsis().child(text);
        let terminal_row = |prefix: &'static str, t: &TerminalInfo, selected: bool| {
            let id = t.id.clone();
            let store = self.store.clone();
            row(
                SharedString::from(format!("{prefix}-{}", t.id)),
                theme,
                selected,
            )
            .on_click(move |_, _, cx| store.update(cx, |s, cx| s.select_terminal(&id, cx)))
            .child(label(t.title.clone()))
            .child(state_label(theme, t.state))
        };

        let inbox: Vec<_> = store
            .inbox()
            .map(|t| terminal_row("inbox", t, false))
            .collect();
        let workspaces: Vec<_> = store
            .workspaces
            .iter()
            .map(|w| {
                let project = store.projects.iter().find(|p| p.id == w.project_id);
                let name = match project {
                    Some(project) if !w.is_worktree => project.name.clone(),
                    _ => w.name.clone(),
                };
                let id = w.id.clone();
                let target = self.store.clone();
                let selected = store.workspace.as_ref() == Some(&w.id);
                row(SharedString::from(w.id.clone()), theme, selected)
                    .on_click(move |_, _, cx| {
                        target.update(cx, |s, cx| s.select_workspace(Some(id.clone()), cx))
                    })
                    .child(square(&name))
                    .child(label(name))
                    .child(muted(w.branch.clone().unwrap_or_default()))
            })
            .collect();
        let loose = store.terminals.iter().any(|t| t.workspace_id.is_none());
        let target = self.store.clone();
        let loose_row = (loose && !workspaces.is_empty()).then(|| {
            row("loose", theme, store.workspace.is_none())
                .on_click(move |_, _, cx| target.update(cx, |s, cx| s.select_workspace(None, cx)))
                .child("Sem workspace")
        });
        let agents: Vec<_> = store
            .terminals
            .iter()
            .map(|t| terminal_row("agent", t, store.focused.as_ref() == Some(&t.id)))
            .collect();

        div()
            .id("sidebar")
            .flex()
            .flex_col()
            .flex_none()
            .w(px(232.))
            .h_full()
            .gap(px(14.))
            .px_2()
            .py(px(10.))
            .border_r_1()
            .border_color(rgb(theme.line))
            .overflow_y_scroll()
            .child(div().px_2().font_weight(FontWeight::SEMIBOLD).child("Flux"))
            .when(!inbox.is_empty(), |side| {
                side.child(div().child(heading(theme, "Inbox")).children(inbox))
            })
            .child(
                div()
                    .child(
                        heading(theme, "Workspaces").child(
                            chip("add-project", theme, "+")
                                .on_click(cx.listener(|this, _, _, cx| this.add_project(cx))),
                        ),
                    )
                    .children(workspaces)
                    .children(loose_row),
            )
            .when(!agents.is_empty(), |side| {
                side.child(
                    div()
                        .mt_auto()
                        .pt_3()
                        .border_t_1()
                        .border_color(rgb(theme.line))
                        .child(heading(theme, "Agentes"))
                        .children(agents),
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
                let (select, close) = (t.id.clone(), t.id.clone());
                let (target, closer) = (self.store.clone(), self.store.clone());
                div()
                    .id(SharedString::from(format!("tab-{}", t.id)))
                    .flex()
                    .items_center()
                    .gap_1()
                    .max_w(px(220.))
                    .pl_3()
                    .pr_1()
                    .py(px(3.))
                    .rounded(px(7.))
                    .border_1()
                    .cursor_pointer()
                    .border_color(if on {
                        rgb(theme.line).into()
                    } else {
                        transparent_black()
                    })
                    .when(on, |tab| tab.bg(rgb(theme.raise)))
                    .when(!on, |tab| tab.text_color(rgb(theme.mut_)))
                    .on_click(move |_, _, cx| {
                        target.update(cx, |s, cx| s.select_terminal(&select, cx))
                    })
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(t.title.clone()),
                    )
                    .child(
                        chip(SharedString::from(format!("close-{}", t.id)), theme, "×").on_click(
                            move |_, _, cx| {
                                cx.stop_propagation();
                                closer.update(cx, |s, cx| s.close_terminal(&close, cx));
                            },
                        ),
                    )
            })
            .collect();

        let client_decorations = matches!(window.window_decorations(), Decorations::Client { .. });
        let new = self.store.clone();
        let split = self.store.clone();
        div()
            .flex()
            .items_center()
            .gap_1()
            .px(px(10.))
            .py_2()
            .children(tabs)
            .child(
                chip("new-tab", theme, "+")
                    .on_click(move |_, _, cx| new.update(cx, |s, _| s.new_terminal())),
            )
            // O vazio entre as abas e os botões arrasta a janela.
            .child(
                div()
                    .flex_1()
                    .h(px(24.))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move()),
            )
            .child(
                chip("split", theme, if store.split { "Unir" } else { "Dividir" })
                    .on_click(move |_, _, cx| split.update(cx, |s, cx| s.toggle_split(cx))),
            )
            .when(client_decorations, |bar| {
                bar.child(
                    chip("minimize", theme, "–").on_click(|_, window, _| window.minimize_window()),
                )
                .child(chip("maximize", theme, "□").on_click(|_, window, _| window.zoom_window()))
                .child(chip("quit", theme, "×").on_click(|_, window, _| window.remove_window()))
            })
    }

    fn panes(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let store = self.store.read(cx);
        let area = div().flex().flex_1().min_h_0().gap_2().px(px(10.)).pb_2();

        let panes: Vec<_> = store
            .visible()
            .into_iter()
            .filter_map(|id| store.terminals.iter().find(|t| t.id == id).cloned())
            .collect();
        if panes.is_empty() {
            let (title, action) = if store.workspaces.is_empty() {
                ("Nenhum projeto aberto", "Adicionar repositório")
            } else {
                ("Nenhum terminal neste workspace", "Abrir terminal")
            };
            let has_projects = !store.workspaces.is_empty();
            return area.items_center().justify_center().child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(title)
                    .child(
                        chip("empty-action", theme, action)
                            .bg(rgb(theme.raise))
                            .text_color(rgb(theme.fg))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if has_projects {
                                    this.store.update(cx, |s, _| s.new_terminal());
                                } else {
                                    this.add_project(cx);
                                }
                            })),
                    ),
            );
        }
        let focused = store.focused.clone();
        area.children(panes.into_iter().map(|info| {
            let on = focused.as_ref() == Some(&info.id);
            let id = info.id.clone();
            let scroll_id = info.id.clone();
            let exit = info.exit_code.map(|code| format!("saiu com {code}"));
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
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .px_3()
                        .py(px(6.))
                        .border_b_1()
                        .border_color(rgb(theme.line))
                        .whitespace_nowrap()
                        .child(info.title.clone())
                        .child(
                            div()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(rgb(theme.mut_))
                                .child(info.cwd.clone()),
                        )
                        .children(
                            exit.map(|text| {
                                div().ml_auto().text_color(rgb(theme.mut_)).child(text)
                            }),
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

    fn status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let store = self.store.read(cx);
        let connection = if store.connected {
            div().child("Daemon ativo")
        } else {
            div().text_color(rgb(theme.warn)).child("Reconectando")
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_4()
            .h(px(26.))
            .px_3()
            .border_t_1()
            .border_color(rgb(theme.line))
            .text_size(px(11.5))
            .text_color(rgb(theme.mut_))
            .child(connection)
            .child(match store.terminals.len() {
                1 => "1 terminal".to_string(),
                n => format!("{n} terminais"),
            })
            .children(store.error.clone().map(|error| {
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(rgb(theme.bad))
                    .child(error)
            }))
            .child(
                chip("theme", theme, if theme.dark { "Claro" } else { "Escuro" })
                    .ml_auto()
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_theme(window, cx))),
            )
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme.bg))
            .text_color(rgb(theme.fg))
            .font_family(UI_FONT)
            .text_size(px(UI_SIZE))
            .key_context(TERMINAL_CONTEXT)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.sidebar(cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(self.tabs(window, cx))
                            .child(self.panes(cx)),
                    ),
            )
            .child(self.status(cx))
    }
}
