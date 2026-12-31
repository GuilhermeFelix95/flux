//! Avisos de atenção: pílula persistente no Flux e janela flutuante (só X11).

use crate::components::{self, ButtonKind};
use flux_protocol::{AttentionItem, AttentionKind, attention_message, tr, trf};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{Shell, right_panel::RightPanelMode};
use crate::state::Store;
use crate::theme::Theme;

const POPUP: (f32, f32) = (320., 104.);

/// Só o X11 puro garante uma janela acima dos outros aplicativos sem roubar foco;
/// nos demais casos o daemon usa a notificação nativa.
pub(crate) fn floating_allowed(os: &str, session: Option<&str>) -> bool {
    os == "linux" && session == Some("x11")
}

fn label(kind: AttentionKind) -> &'static str {
    match kind {
        AttentionKind::Approval => tr!("Aprovação pendente", "Approval pending"),
        AttentionKind::Question => tr!("Pergunta aguardando resposta", "Question awaiting answer"),
        AttentionKind::Credential => tr!("Credenciais solicitadas", "Credentials requested"),
        AttentionKind::Worktree => tr!(
            "Worktree aguardando aprovação",
            "Worktree awaiting approval"
        ),
        AttentionKind::Vault => tr!(
            "Cofre aguardando autorização",
            "Vault awaiting authorization"
        ),
        AttentionKind::Failure => tr!("Falha em um agente", "Agent failure"),
    }
}

/// Título exibido só dentro do app; terminais nunca viram "Conversa".
fn attention_title(store: &Store, id: &str) -> String {
    if let Some(term) = store.terminals.iter().find(|t| t.id == id) {
        let title = term.title.trim();
        return if title.is_empty() {
            "Terminal".into()
        } else {
            title.to_owned()
        };
    }
    if store.is_sidebar_terminal(id) {
        return "Terminal".into();
    }
    store
        .threads
        .iter()
        .find(|t| t.id == id)
        .map(|t| t.title.clone())
        .or_else(|| {
            store
                .subagents
                .values()
                .flatten()
                .find(|a| a.child_thread_id == id)
                .map(|a| a.title.clone())
        })
        .unwrap_or_else(|| tr!("Conversa", "Chat").into())
}

fn button(id: impl Into<ElementId>, theme: Theme, text: &'static str) -> Stateful<Div> {
    components::button(id, theme, ButtonKind::Secondary, text)
        .tab_index(0)
        .focus(|b| b.border_color(rgb(theme.acc)))
}

fn dot(color: u32) -> Div {
    div().flex_none().size(px(7.)).rounded_full().bg(rgb(color))
}

/// Raiz da janela flutuante. Texto genérico: pode aparecer sobre qualquer tela.
pub(crate) struct AttentionAlert {
    theme: Theme,
    message: String,
    shell: WeakEntity<Shell>,
    main: AnyWindowHandle,
}

impl Render for AttentionAlert {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_between()
            .p(px(12.))
            .bg(rgb(theme.pane))
            .border_1()
            .border_color(rgb(theme.line))
            .text_color(rgb(theme.fg))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(dot(theme.warn))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Flux"),
                    ),
            )
            .child(div().text_size(px(12.)).child(self.message.clone()))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        button("alert-close", theme, tr!("Fechar", "Close")).on_click(cx.listener(
                            |this, _, window, cx| {
                                let shell = this.shell.clone();
                                window.remove_window();
                                cx.defer(move |cx| {
                                    let _ = shell.update(cx, |shell, _| shell.dismiss_alert());
                                });
                            },
                        )),
                    )
                    .child(button("alert-open", theme, tr!("Abrir", "Open")).on_click(
                        cx.listener(|this, _, _, cx| {
                            let (shell, main) = (this.shell.clone(), this.main);
                            cx.defer(move |cx| {
                                let _ = main.update(cx, |_, window, cx| {
                                    window.activate_window();
                                    let _ = shell.update(cx, |shell, cx| {
                                        shell.open_first_attention(window, cx)
                                    });
                                });
                            });
                        }),
                    )),
            )
    }
}

impl Shell {
    /// Pendências a exibir: falhas dispensadas ficam de fora.
    pub(super) fn attention_items(&self, cx: &App) -> Vec<AttentionItem> {
        self.store
            .read(cx)
            .attention
            .iter()
            .filter(|i| !self.prefs.dismissed_attention.contains(&i.key))
            .cloned()
            .collect()
    }

    /// `(notificação, som)`, ambos ligados por padrão.
    fn notification_prefs(&self) -> (bool, bool) {
        (
            self.prefs.notifications.unwrap_or(true),
            self.prefs.notification_sound.unwrap_or(true),
        )
    }

    pub(crate) fn set_notification_prefs(
        &mut self,
        show: bool,
        sound: bool,
        cx: &mut Context<Self>,
    ) {
        self.prefs.notifications = Some(show);
        self.prefs.notification_sound = Some(sound);
        self.prefs.save();
        cx.notify();
    }

    pub(super) fn dismiss_failure(&mut self, key: String, cx: &mut Context<Self>) {
        self.prefs.dismissed_attention.insert(key);
        self.prefs.save();
        cx.notify();
    }

    fn dismiss_alert(&mut self) {
        self.attention_popup = None;
        self.alert_seen = self.alert_keys.clone();
    }

    fn open_first_attention(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = self.attention_items(cx).first() {
            self.open_attention(&item.thread_id.clone(), window, cx);
        }
    }

    /// Abre a pendência no alvo correto: terminal (aba ou sidebar) ou conversa.
    fn open_attention(&mut self, target_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (sidebar_ws, terminal_known, terminal_tab) = {
            let store = self.store.read(cx);
            let sidebar_ws = store
                .sidebar_terminals
                .iter()
                .find(|(_, tid)| tid.as_str() == target_id)
                .map(|(ws, _)| ws.clone());
            let terminal_known =
                sidebar_ws.is_some() || store.terminals.iter().any(|t| t.id == target_id);
            let terminal_tab = store
                .all_tabs()
                .into_iter()
                .any(|t| t.id == target_id && !t.chat && !t.plugin);
            (sidebar_ws, terminal_known, terminal_tab)
        };
        if let Some(ws) = sidebar_ws {
            self.open_sidebar_terminal(&ws, window, cx);
        } else if terminal_known {
            if terminal_tab {
                self.open_terminal_tab(target_id, window, cx);
            }
            // Terminal conhecido sem aba (ex.: login em Configurações): nunca vira conversa.
        } else {
            self.open_linked_thread(target_id, false, window, cx);
        }
    }

    fn clear_navigation_overlays(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_settings(cx);
        self.assistant_open = false;
        self.memory_open = false;
        self.vault_open = false;
        self.vault_form.clear_secret(window, cx);
    }

    fn open_terminal_tab(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_navigation_overlays(window, cx);
        if self.store.update(cx, |s, cx| s.select_terminal_tab(id, cx)) {
            cx.notify();
        }
    }

    fn open_sidebar_terminal(&mut self, ws_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_navigation_overlays(window, cx);
        self.store.update(cx, |s, cx| {
            s.select_workspace(Some(ws_id.to_owned()), cx);
            // Em layout multi-painel sem abas no workspace, o foco da aba anterior
            // ainda apontaria para outro workspace; a sidebar precisa desta sessão.
            if s.focused_workspace().as_deref() != Some(ws_id) {
                s.workspace = Some(ws_id.to_owned());
                s.active = None;
                s.focused = None;
                cx.notify();
            }
        });
        self.set_right_panel_mode(RightPanelMode::Terminal, window, cx);
        if !self.review_open || self.review_closing {
            self.open_review(cx);
        }
        window.focus(&self.sidebar_terminal_focus, cx);
        cx.notify();
    }

    /// Informa o daemon sobre foco/flutuante e mantém a janela de aviso em dia.
    pub(super) fn sync_attention(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = window.is_window_active();
        let floating = self.floating_ok;
        let focused_terminal = if self.sidebar_terminal_focus.is_focused(window) {
            self.store.read(cx).active_sidebar_terminal.clone()
        } else {
            let store = self.store.read(cx);
            store
                .focused
                .clone()
                .filter(|id| store.screens.contains_key(id))
        };
        let (show, sound) = self.notification_prefs();
        self.store.update(cx, |s, _| {
            s.set_notifications(show, sound);
            s.set_presence(focused, floating, focused_terminal)
        });
        let loaded = self.store.read(cx).attention_loaded;
        if loaded {
            let store = self.store.read(cx);
            let before = self.prefs.dismissed_attention.len();
            self.prefs
                .dismissed_attention
                .retain(|key| store.attention.iter().any(|i| &i.key == key));
            if before != self.prefs.dismissed_attention.len() {
                self.prefs.save();
            }
        }
        let items = self.attention_items(cx);
        self.alert_keys = items.iter().map(|i| i.key.clone()).collect();
        self.alert_seen.retain(|key| self.alert_keys.contains(key));
        if focused {
            self.alert_seen = self.alert_keys.clone();
        }
        let fresh: Vec<AttentionKind> = items
            .iter()
            .filter(|i| !self.alert_seen.contains(&i.key))
            .map(|i| i.kind)
            .collect();
        let message = (show && floating && !focused)
            .then(|| attention_message(&fresh))
            .flatten();
        let Some(message) = message else {
            if let Some(popup) = self.attention_popup.take() {
                let _ = popup.update(cx, |_, window, _| window.remove_window());
            }
            return;
        };
        if self.attention_opening {
            return;
        }
        if let Some(popup) = self.attention_popup {
            let text = message.clone();
            let updated = popup.update(cx, |alert, _, cx| {
                // O `Store` notifica a cada saída de terminal; só redesenha se mudou.
                if alert.message != text {
                    alert.message = text;
                    cx.notify();
                }
            });
            if updated.is_ok() {
                return;
            }
        }
        let size = size(px(POPUP.0), px(POPUP.1));
        let screen = cx.primary_display().map(|d| d.bounds()).unwrap_or_default();
        let origin = point(
            screen.origin.x + screen.size.width - size.width - px(16.),
            screen.origin.y + px(48.),
        );
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(origin, size))),
            titlebar: None,
            kind: WindowKind::PopUp,
            focus: false,
            is_movable: false,
            app_id: Some(crate::app_id()),
            ..Default::default()
        };
        let (theme, shell, main) = (self.theme, cx.weak_entity(), window.window_handle());
        let open = cx.open_window(options, move |_, cx| {
            cx.new(|_| AttentionAlert {
                theme,
                message,
                shell,
                main,
            })
        });
        self.attention_opening = true;
        cx.spawn_in(window, async move |this, cx| {
            let opened = open.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.attention_opening = false;
                match opened {
                    Ok(popup) => this.attention_popup = Some(popup),
                    Err(error) => {
                        eprintln!("aviso flutuante indisponível: {error:#}");
                        this.floating_ok = false;
                    }
                }
                // O estado pode ter mudado enquanto a janela abria.
                this.sync_attention(window, cx);
            });
        })
        .detach();
    }

    /// Pílula `Atenção · N` e a lista; permanece enquanto houver pendência.
    pub(super) fn attention_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let items = self.attention_items(cx);
        if items.is_empty() {
            return None;
        }
        let theme = self.theme;
        let failed = items.iter().any(|i| i.kind == AttentionKind::Failure);
        let pill = button("attention-pill", theme, "")
            .flex()
            .items_center()
            .gap_2()
            .bg(rgb(theme.pane))
            .border_color(rgb(theme.pane))
            .text_color(rgb(theme.fg))
            .child(dot(if failed { theme.bad } else { theme.warn }))
            .child(trf!("Atenção · {}", "Attention · {}", items.len()))
            .on_click(cx.listener(|this, _, _, cx| {
                this.attention_open = !this.attention_open;
                cx.notify();
            }));
        let list = self.attention_open.then(|| {
            let store = self.store.read(cx);
            let rows: Vec<_> = items
                .into_iter()
                .enumerate()
                .map(|(index, item)| {
                    let title = attention_title(store, &item.thread_id);
                    let failure = item.kind == AttentionKind::Failure;
                    let thread = item.thread_id.clone();
                    let key = item.key;
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(dot(if failure { theme.bad } else { theme.warn }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_size(px(12.)).child(label(item.kind)))
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(rgb(theme.mut_))
                                        .truncate()
                                        .child(title),
                                ),
                        )
                        .child(
                            button(("attention-open", index), theme, tr!("Abrir", "Open"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.attention_open = false;
                                    this.open_attention(&thread, window, cx);
                                    cx.notify();
                                })),
                        )
                        .when(failure, |row| {
                            row.child(
                                button(("attention-dismiss", index), theme, "×")
                                    .tooltip(|window, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new(tr!(
                                            "Dispensar aviso",
                                            "Dismiss alert"
                                        ))
                                        .build(window, cx)
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.dismiss_failure(key.clone(), cx);
                                    })),
                            )
                        })
                })
                .collect();
            div()
                .id("attention-list")
                .w(px(300.))
                .max_h(px(320.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_2()
                .p(px(10.))
                .rounded(px(crate::theme::radius::LG))
                .bg(rgb(theme.pane))
                .border_1()
                .border_color(rgb(theme.line))
                .shadow_lg()
                .text_color(rgb(theme.fg))
                .children(rows)
        });
        Some(
            div()
                .relative()
                .flex_none()
                .mr_1()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(div().occlude().child(pill))
                .children(list.map(|list| {
                    let at_bottom = self.tabbar_edge == crate::shell::slots::TabbarEdge::Bottom;
                    deferred(
                        div()
                            .absolute()
                            .right_0()
                            .map(|d| {
                                if at_bottom {
                                    d.bottom(px(36.))
                                } else {
                                    d.top(px(36.))
                                }
                            })
                            .child(list.occlude()),
                    )
                }))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{AttentionItem, AttentionKind, Shell, attention_title, floating_allowed};
    use crate::prefs::{UiPrefs, with_test_path};
    use crate::shell::right_panel::RightPanelMode;
    use flux_protocol::{AgentState, Project, TerminalInfo, Thread, Workspace};
    use gpui::TestAppContext;

    #[gpui::test]
    fn failure_notice_is_dismissible_persisted_and_pruned(cx: &mut TestAppContext) {
        assert!(floating_allowed("linux", Some("x11")));
        assert!(!floating_allowed("linux", Some("wayland")));
        assert!(!floating_allowed("macos", None));

        let file = std::env::temp_dir().join(format!("flux-attention-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&file);
        with_test_path(file.clone(), || {
            cx.update(gpui_kit::init);
            let (shell, cx) = cx.add_window_view(Shell::new);
            let failure = AttentionItem::new(AttentionKind::Failure, "", "t1");
            let approval = AttentionItem::new(AttentionKind::Approval, "1", "t2");
            let items = vec![failure.clone(), approval];
            shell.update(cx, |shell, cx| {
                shell.store.update(cx, |s, cx| {
                    s.attention = items.clone();
                    s.attention_loaded = true;
                    cx.notify();
                });
            });
            cx.run_until_parked();
            shell.update(cx, |shell, cx| {
                assert_eq!(shell.attention_items(cx).len(), 2);
                shell.dismiss_failure(failure.key.clone(), cx);
                assert_eq!(shell.attention_items(cx).len(), 1);
            });
            assert!(UiPrefs::load().dismissed_attention.contains(&failure.key));
            shell.update(cx, |shell, cx| {
                shell.store.update(cx, |s, cx| {
                    s.attention.clear();
                    cx.notify();
                });
            });
            cx.run_until_parked();
            assert!(
                UiPrefs::load().dismissed_attention.is_empty(),
                "erro resolvido"
            );

            // Flutuante (X11): abre sem foco, fecha ao focar o Flux, não volta ao mesmo item.
            shell.update(cx, |shell, _| shell.floating_ok = true);
            cx.deactivate_window();
            let pend = |cx: &mut gpui::VisualTestContext, id: &str| {
                let item = AttentionItem::new(AttentionKind::Question, id, "t2");
                shell.update(cx, |shell, cx| {
                    shell.store.update(cx, |s, cx| {
                        s.attention = vec![item];
                        cx.notify();
                    });
                });
                cx.run_until_parked();
            };
            pend(cx, "q1");
            assert_eq!(cx.cx.windows().len(), 2, "aviso flutuante aberto");
            cx.update(|window, _| window.activate_window());
            cx.run_until_parked();
            assert_eq!(cx.cx.windows().len(), 1, "fecha ao focar o Flux");
            cx.deactivate_window();
            pend(cx, "q1");
            assert_eq!(cx.cx.windows().len(), 1, "já visto");
            pend(cx, "q2");
            assert_eq!(cx.cx.windows().len(), 2, "pendência nova");
        });
        let _ = std::fs::remove_file(file);
    }

    #[gpui::test]
    fn opening_terminal_attention_navigates_to_tab_and_sidebar_without_opening_a_conversation(
        cx: &mut TestAppContext,
    ) {
        let file = std::env::temp_dir().join(format!(
            "flux-attention-targets-{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&file);
        with_test_path(file.clone(), || {
            cx.update(gpui_kit::init);
            let (shell, cx) = cx.add_window_view(Shell::new);
            let store = shell.update(cx, |shell, _| shell.store.clone());
            store.update(cx, |s, cx| {
                s.connected = true;
                s.terminals_loaded = true;
                s.projects = vec![
                    Project {
                        id: "p1".into(),
                        name: "Um".into(),
                        root_path: "/tmp/p1".into(),
                    },
                    Project {
                        id: "p2".into(),
                        name: "Dois".into(),
                        root_path: "/tmp/p2".into(),
                    },
                ];
                s.workspaces = vec![
                    Workspace {
                        id: "ws1".into(),
                        project_id: "p1".into(),
                        name: "main".into(),
                        path: "/tmp/p1".into(),
                        branch: None,
                        is_worktree: false,
                    },
                    Workspace {
                        id: "ws2".into(),
                        project_id: "p2".into(),
                        name: "main".into(),
                        path: "/tmp/p2".into(),
                        branch: None,
                        is_worktree: false,
                    },
                ];
                s.threads = vec![Thread {
                    id: "t1".into(),
                    workspace_id: "ws1".into(),
                    provider_id: "mock".into(),
                    title: "Conversa 1".into(),
                    state: AgentState::Idle,
                    mode: "ask".into(),
                }];
                s.chats.insert("t1".into(), crate::state::Chat::default());
                s.terminals = vec![
                    TerminalInfo {
                        id: "term_tab".into(),
                        workspace_id: Some("ws1".into()),
                        title: "build".into(),
                        cwd: "/tmp/p1".into(),
                        state: AgentState::Idle,
                        message: None,
                        exit_code: None,
                    },
                    TerminalInfo {
                        id: "term_side".into(),
                        workspace_id: Some("ws2".into()),
                        title: "zsh".into(),
                        cwd: "/tmp/p2".into(),
                        state: AgentState::Idle,
                        message: None,
                        exit_code: None,
                    },
                ];
                s.sidebar_terminals.insert("ws2".into(), "term_side".into());
                s.workspace = Some("ws1".into());
                s.select_tab("t1", cx);
                s.attention = vec![AttentionItem::new(AttentionKind::Question, "", "term_tab")];
                s.attention_loaded = true;
                cx.notify();
            });

            // Título do terminal e de conversa não se misturam.
            assert_eq!(
                store.read_with(cx, |s, _| attention_title(s, "term_tab")),
                "build"
            );
            assert_eq!(
                store.read_with(cx, |s, _| attention_title(s, "term_side")),
                "zsh"
            );
            assert_eq!(
                store.read_with(cx, |s, _| attention_title(s, "t1")),
                "Conversa 1"
            );

            // 1) Terminal em aba: "Abrir" foca a aba do terminal e nunca cria/abre conversa.
            shell.update_in(cx, |shell, window, cx| {
                shell.open_first_attention(window, cx)
            });
            cx.run_until_parked();
            assert_eq!(
                store.read_with(cx, |s, _| (s.focused.clone(), s.workspace.clone())),
                (Some("term_tab".into()), Some("ws1".into()))
            );
            assert!(store.read_with(cx, |s, _| s.screens.contains_key("term_tab")));
            assert!(!store.read_with(cx, |s, _| s.chats.contains_key("term_tab")));
            assert_eq!(store.read_with(cx, |s, _| s.threads.len()), 1);

            // 2) Terminal da sidebar: navega ao workspace dono, abre o painel Terminal e foca a sessão.
            store.update(cx, |s, cx| {
                s.attention = vec![AttentionItem::new(AttentionKind::Approval, "", "term_side")];
                cx.notify();
            });
            shell.update_in(cx, |shell, window, cx| {
                shell.open_first_attention(window, cx);
                assert!(shell.sidebar_terminal_focus.is_focused(window));
            });
            cx.run_until_parked();
            assert_eq!(
                store.read_with(cx, |s, _| s.workspace.clone()),
                Some("ws2".into())
            );
            assert_eq!(
                store.read_with(cx, |s, _| s.focused_workspace()),
                Some("ws2".into())
            );
            assert_eq!(
                store.read_with(cx, |s, _| s.active_sidebar_terminal.clone()),
                Some("term_side".into())
            );
            assert!(shell.read_with(cx, |s, _| s.review_open));
            assert_eq!(
                shell.read_with(cx, |s, app| s.current_right_panel_mode(app)),
                RightPanelMode::Terminal
            );
            let sent = store.read_with(cx, |s, _| s.take_sent_messages());
            assert!(
                sent.iter().any(|m| {
                    m["method"] == "terminal.attach" && m["params"]["id"] == "term_side"
                }),
                "deve anexar o terminal da sidebar: {sent:?}"
            );
            assert!(!store.read_with(cx, |s, _| s.chats.contains_key("term_side")));
            assert_eq!(
                store.read_with(cx, |s, _| s.focused.clone()),
                None,
                "o terminal da sidebar não pode abrir uma conversa"
            );

            // 3) Pendência de conversa continua abrindo a conversa certa.
            store.update(cx, |s, cx| {
                s.attention = vec![AttentionItem::new(AttentionKind::Question, "", "t1")];
                cx.notify();
            });
            shell.update_in(cx, |shell, window, cx| {
                shell.open_first_attention(window, cx)
            });
            cx.run_until_parked();
            assert_eq!(
                store.read_with(cx, |s, _| (s.focused.clone(), s.workspace.clone())),
                (Some("t1".into()), Some("ws1".into()))
            );
        });
        let _ = std::fs::remove_file(file);
    }
}
