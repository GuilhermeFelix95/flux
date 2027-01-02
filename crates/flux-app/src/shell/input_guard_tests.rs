use super::{PaletteAction, SettingsSection, Shell, right_panel::RightPanelMode};
use gpui_kit::{AppContext, Entity, KeyBinding, NoAction, base::Root, px, size};

/// Shell real sob `Root`, com os bindings do `main.rs` e `ui.json` temporário.
fn with_shell(
    name: &str,
    cx: &mut gpui::TestAppContext,
    test: impl FnOnce(&Entity<Shell>, &mut gpui::VisualTestContext),
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.bind_keys(
            ["tab", "shift-tab", "escape"]
                .map(|key| KeyBinding::new(key, NoAction {}, Some(super::TERMINAL_CONTEXT))),
        );
    });
    let prefs_path = std::env::temp_dir().join(format!(
        "flux-guard-{name}-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    crate::prefs::with_test_path(prefs_path.clone(), || {
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None::<Entity<Shell>>));
        let out = slot.clone();
        let window = cx.open_window(size(px(1280.), px(820.)), move |window, cx| {
            let shell = cx.new(|cx| Shell::new(window, cx));
            *out.borrow_mut() = Some(shell.clone());
            Root::new(shell, window, cx)
        });
        let shell = slot.borrow().clone().unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        shell.update(&mut vcx, |shell, cx| {
            shell.set_reduced_motion(true, cx);
            shell.store.update(cx, |s, cx| {
                s.connected = true;
                s.projects = vec![flux_protocol::Project {
                    id: "p1".into(),
                    name: "Um".into(),
                    root_path: "/tmp/p1".into(),
                }];
                s.workspaces = vec![flux_protocol::Workspace {
                    id: "ws1".into(),
                    project_id: "p1".into(),
                    name: "main".into(),
                    path: "/tmp/p1".into(),
                    branch: Some("main".into()),
                    is_worktree: false,
                }];
                s.threads = vec![flux_protocol::Thread {
                    id: "t1".into(),
                    workspace_id: "ws1".into(),
                    provider_id: "antigravity".into(),
                    title: "T1".into(),
                    state: flux_protocol::AgentState::Idle,
                    mode: "ask".into(),
                }];
                s.workspace = Some("ws1".into());
                s.select_tab("t1", cx);
                s.chats.insert("t1".into(), crate::state::Chat::default());
                s.screens
                    .insert("t1".into(), crate::state::Screen::default());
                cx.notify();
            });
        });
        draw(&mut vcx);
        test(&shell, &mut vcx);
    });
    let _ = std::fs::remove_file(&prefs_path);
}

fn draw(vcx: &mut gpui::VisualTestContext) {
    for _ in 0..2 {
        vcx.update(|window, _| window.refresh());
        vcx.run_until_parked();
    }
}

fn press(vcx: &mut gpui::VisualTestContext, key: &'static str) {
    let window = vcx.windows()[0];
    vcx.dispatch_keystroke(window, gpui::Keystroke::parse(key).unwrap());
    vcx.run_until_parked();
}

fn ask(shell: &Entity<Shell>, vcx: &mut gpui::VisualTestContext) {
    shell.update(vcx, |shell, cx| {
        shell.store.update(cx, |s, cx| {
            s.pending_questions.insert(
                "t1".into(),
                flux_protocol::QuestionRequest {
                    request_id: "q1".into(),
                    thread_id: "t1".into(),
                    questions: vec![flux_protocol::QuestionSpec {
                        question: "Continuar?".into(),
                        options: vec!["Sim".into(), "Não".into()],
                        multi_select: false,
                    }],
                },
            );
            cx.notify();
        });
        cx.notify();
    });
    draw(vcx);
}

fn sent(shell: &gpui::Entity<Shell>, vcx: &mut gpui::VisualTestContext) -> Vec<serde_json::Value> {
    shell.update(vcx, |shell, cx| {
        shell.store.update(cx, |s, _| s.take_sent_messages())
    })
}

/// A pergunta segue intocada e nada chegou ao PTY.
fn assert_no_leak(shell: &Entity<Shell>, vcx: &mut gpui::VisualTestContext, key: &'static str) {
    let messages = sent(shell, vcx);
    let draft = shell.read_with(vcx, |s, app| {
        s.store
            .read(app)
            .pending_questions
            .contains_key("t1")
            .then(|| {
                s.question_drafts
                    .get("t1")
                    .map(|d| (d.state.cursor, d.state.selected.clone()))
            })
    });
    eprintln!("tecla={key} draft={draft:?} enviado={messages:?}");
    assert_eq!(
        draft,
        Some(Some((0, vec![Vec::new()]))),
        "{key} vazou para pending_questions"
    );
    assert!(
        !messages.iter().any(|m| m["method"] == "terminal.input"),
        "{key} vazou para o PTY"
    );
}

#[gpui::test]
fn model_search_keys_stay_in_the_input(cx: &mut gpui::TestAppContext) {
    with_shell("model", cx, |shell, vcx| {
        ask(shell, vcx);
        shell.update(vcx, |shell, cx| {
            shell.open_config = Some(("t1".into(), "__model__".into()));
            cx.notify();
        });
        draw(vcx);
        for key in ["down", "1", "enter", "tab", "escape"] {
            // `tab` move o foco: cada tecla parte do campo de busca.
            vcx.update(|window, app| {
                shell.update(app, |shell, cx| {
                    shell
                        .model_search
                        .update(cx, |input, cx| input.focus(window, cx));
                });
            });
            draw(vcx);
            sent(shell, vcx);
            press(vcx, key);
            assert_no_leak(shell, vcx, key);
        }
    });
}

#[gpui::test]
fn tab_rename_keys_stay_in_the_input(cx: &mut gpui::TestAppContext) {
    with_shell("rename", cx, |shell, vcx| {
        for with_question in [true, false] {
            if with_question {
                ask(shell, vcx);
            } else {
                shell.update(vcx, |shell, cx| {
                    shell.store.update(cx, |s, _| s.pending_questions.clear());
                    cx.notify();
                });
                draw(vcx);
                assert!(shell.read_with(vcx, |s, _| s.question_drafts.is_empty()));
            }
            for key in ["down", "1", "tab", "escape", "enter"] {
                vcx.update(|window, app| {
                    shell.update(app, |shell, cx| {
                        shell.renaming_tab = Some("t1".into());
                        shell.rename_tab_input.update(cx, |input, cx| {
                            input.set_value("Novo", window, cx);
                            input.focus(window, cx);
                        });
                        cx.notify();
                    });
                });
                draw(vcx);
                sent(shell, vcx);
                press(vcx, key);
                if with_question {
                    assert_no_leak(shell, vcx, key);
                } else {
                    let messages = sent(shell, vcx);
                    eprintln!("sem pergunta tecla={key} enviado={messages:?}");
                    assert!(
                        !messages.iter().any(|m| m["method"] == "terminal.input"),
                        "{key} vazou para o PTY"
                    );
                }
            }
        }
    });
}

fn arm_login(shell: &Entity<Shell>, vcx: &mut gpui::VisualTestContext) {
    shell.update(vcx, |shell, cx| {
        shell.open_settings(cx);
        shell.settings_section = SettingsSection::Providers;
        shell.store.update(cx, |s, cx| {
            s.login_terminal = Some("login-1".into());
            cx.notify();
        });
    });
    draw(vcx);
}

fn assert_left_settings(shell: &Entity<Shell>, vcx: &mut gpui::VisualTestContext, via: &str) {
    let (open, login) = shell.read_with(vcx, |s, app| {
        (s.settings_open, s.store.read(app).login_terminal.clone())
    });
    eprintln!("saída={via} settings_open={open} login_terminal={login:?}");
    assert!(!open, "{via} não saiu de Configurações");
    assert_eq!(login, None, "{via} deixou login_terminal órfão");
}

#[gpui::test]
fn every_settings_exit_closes_the_login_terminal(cx: &mut gpui::TestAppContext) {
    with_shell("settings", cx, |shell, vcx| {
        let palette = [
            PaletteAction::NewChat,
            PaletteAction::NewTerminal,
            PaletteAction::ToggleSplit,
            PaletteAction::SelectWorkspace("ws1".into()),
            PaletteAction::SelectTab("t1".into()),
            PaletteAction::OpenFile("a.txt".into()),
            PaletteAction::OpenPluginBlock {
                plugin_id: "x".into(),
                block_id: "y".into(),
            },
        ];
        for (at, action) in palette.into_iter().enumerate() {
            arm_login(shell, vcx);
            vcx.update(|window, app| {
                shell.update(app, |shell, cx| {
                    shell.run_palette_action(action, window, cx)
                });
            });
            assert_left_settings(shell, vcx, &format!("palette #{at}"));
        }
        for (action, payload) in [
            (
                "workspace.select",
                serde_json::json!({"workspace_id": "ws1"}),
            ),
            ("tab.select", serde_json::json!({"tab_id": "t1"})),
            ("tab.new", serde_json::json!({})),
            ("pane.split", serde_json::json!({})),
        ] {
            arm_login(shell, vcx);
            vcx.update(|window, app| {
                shell.update(app, |shell, cx| {
                    shell.store.update(cx, |s, _| {
                        s.pending_app_actions.push((action.into(), payload));
                    });
                    shell.drain_plugin_app_actions(window, cx);
                });
            });
            assert_left_settings(shell, vcx, action);
        }
        shell.update(vcx, |shell, cx| {
            shell.store.update(cx, |s, cx| s.select_tab("t1", cx));
        });
        for selector in ["side-tab-t1", "flux-assistant-entry"] {
            arm_login(shell, vcx);
            let bounds = vcx.debug_bounds(selector).expect(selector);
            vcx.simulate_click(bounds.center(), gpui::Modifiers::none());
            vcx.run_until_parked();
            assert_left_settings(shell, vcx, selector);
        }
    });
}

#[gpui::test]
fn browser_page_drops_terminal_context_under_modals(cx: &mut gpui::TestAppContext) {
    with_shell("browser", cx, |shell, vcx| {
        shell.update(vcx, |shell, cx| {
            shell.store.update(cx, |s, cx| {
                s.official = vec![flux_protocol::OfficialPlugin {
                    id: "browser".into(),
                    name: "Navegador".into(),
                    supported: true,
                    installed: true,
                    enabled: true,
                    engine: "chrome".into(),
                    engines: vec!["chrome".into()],
                    enabled_engines: vec!["chrome".into()],
                    ..Default::default()
                }];
                cx.notify();
            });
        });
        vcx.update(|window, app| {
            shell.update(app, |shell, cx| {
                shell.set_right_panel_mode(RightPanelMode::Browser, window, cx);
                shell.open_review(cx);
                shell.browser_focus.focus(window, cx);
            });
        });
        draw(vcx);
        let terminal = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, _| {
                let stack = window.context_stack();
                eprintln!("context_stack={stack:?}");
                stack.iter().any(|c| c.contains(super::TERMINAL_CONTEXT))
            })
        };
        assert!(terminal(vcx), "página viva deve ter TERMINAL_CONTEXT");
        shell.update(vcx, |shell, cx| {
            shell.usage_open = true;
            cx.notify();
        });
        draw(vcx);
        vcx.update(|window, app| assert!(shell.read(app).browser_focus.is_focused(window)));
        assert!(!terminal(vcx), "modal não pode manter TERMINAL_CONTEXT");
    });
}

/// Depois que o campo some da tela, a pergunta e o PTY voltam a receber teclas.
fn assert_keys_return(
    shell: &Entity<Shell>,
    vcx: &mut gpui::VisualTestContext,
    terminal: &'static str,
    via: &str,
) {
    draw(vcx);
    vcx.update(|window, app| {
        assert!(
            shell.read(app).focus.is_focused(window),
            "{via}: foco órfão"
        );
    });
    shell.update(vcx, |shell, cx| {
        shell.store.update(cx, |s, _| s.pending_questions.clear());
        cx.notify();
    });
    draw(vcx);
    sent(shell, vcx);
    press(vcx, "down");
    let messages = sent(shell, vcx);
    eprintln!("{via}: PTY recebeu {messages:?}");
    assert!(
        messages
            .iter()
            .any(|m| m["method"] == "terminal.input" && m["params"]["id"] == terminal),
        "{via}: PTY bloqueado"
    );
}

fn assert_question_answers(shell: &Entity<Shell>, vcx: &mut gpui::VisualTestContext, via: &str) {
    draw(vcx);
    ask(shell, vcx);
    press(vcx, "down");
    let cursor = shell.read_with(vcx, |s, _| s.question_drafts["t1"].state.cursor);
    eprintln!("{via}: cursor da pergunta={cursor}");
    assert_eq!(cursor, 1, "{via}: pergunta bloqueada");
}

fn focus_model_search(shell: &Entity<Shell>, vcx: &mut gpui::VisualTestContext) {
    vcx.update(|_, app| {
        shell.update(app, |shell, cx| {
            shell.open_config = Some(("t1".into(), "__model__".into()));
            cx.notify();
        });
    });
    draw(vcx);
    vcx.update(|window, app| {
        shell.update(app, |shell, cx| {
            shell
                .model_search
                .update(cx, |input, cx| input.focus(window, cx));
        });
    });
    draw(vcx);
}

fn start_rename(shell: &Entity<Shell>, vcx: &mut gpui::VisualTestContext) {
    vcx.update(|window, app| {
        shell.update(app, |shell, cx| {
            shell.renaming_tab = Some("t1".into());
            shell
                .rename_tab_input
                .update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
        });
    });
    draw(vcx);
}

#[gpui::test]
fn diff_card_commit_form_sends_the_action(cx: &mut gpui::TestAppContext) {
    with_shell("git-card", cx, |shell, vcx| {
        shell.update(vcx, |shell, cx| {
            shell.prefs.diff_card_open = true;
            shell.store.update(cx, |s, cx| {
                s.ui_privileged = true;
                s.ws_status = std::sync::Arc::new(flux_protocol::WorkspaceStatus {
                    branch: Some("main".into()),
                    changes: vec![flux_protocol::FileChange {
                        path: "a.rs".into(),
                        status: "M".into(),
                        unpushed: false,
                    }],
                    unpushed_commits: 0,
                    agent: None,
                });
                let ws = s.focused_workspace().expect("workspace");
                s.git.entry(ws).or_default().flow = Some(flux_protocol::GitFlow {
                    branch: Some("main".into()),
                    default_branch: Some("main".into()),
                    ..Default::default()
                });
                cx.notify();
            });
        });
        draw(vcx);
        let click = |vcx: &mut gpui::VisualTestContext, id: &'static str| {
            let bounds = vcx.debug_bounds(id).unwrap_or_else(|| panic!("{id}"));
            vcx.simulate_click(bounds.center(), Default::default());
            draw(vcx);
        };
        click(vcx, "git-commit");
        vcx.simulate_input("ui: teste");
        click(vcx, "git-commit-confirm");
        shell.read_with(vcx, |s, cx| {
            let panel = s.store.read(cx).git_panel().expect("painel");
            assert_eq!(panel.busy, Some("Fazendo commit…"));
            assert_eq!(s.commit_message.read(cx).value().as_ref(), "ui: teste");
        });
    });
}

#[gpui::test]
fn missing_git_identity_is_asked_inside_the_card(cx: &mut gpui::TestAppContext) {
    with_shell("git-identity", cx, |shell, vcx| {
        shell.update(vcx, |shell, cx| {
            shell.prefs.diff_card_open = true;
            shell.store.update(cx, |s, cx| {
                s.ui_privileged = true;
                s.ws_status = std::sync::Arc::new(flux_protocol::WorkspaceStatus {
                    branch: Some("main".into()),
                    changes: vec![flux_protocol::FileChange {
                        path: "a.rs".into(),
                        status: "M".into(),
                        unpushed: false,
                    }],
                    unpushed_commits: 0,
                    agent: None,
                });
                let ws = s.focused_workspace().expect("workspace");
                s.git.entry(ws).or_default().flow = Some(flux_protocol::GitFlow {
                    missing_identity: Some(flux_protocol::Identity {
                        name: "Ana".into(),
                        email: "42+ana@users.noreply.github.com".into(),
                    }),
                    ..Default::default()
                });
                cx.notify();
            });
        });
        draw(vcx);
        for id in ["git-commit", "git-identity-save"] {
            let bounds = vcx.debug_bounds(id).unwrap_or_else(|| panic!("{id}"));
            vcx.simulate_click(bounds.center(), Default::default());
            draw(vcx);
        }
        shell.read_with(vcx, |s, cx| {
            let panel = s.store.read(cx).git_panel().expect("painel");
            assert_eq!(panel.busy, Some("Salvando…"));
            assert_eq!(s.identity_name.read(cx).value().as_ref(), "Ana");
        });
    });
}

#[gpui::test]
fn right_panel_opens_and_closes_per_project(cx: &mut gpui::TestAppContext) {
    with_shell("panel-project", cx, |shell, vcx| {
        shell.update(vcx, |shell, cx| {
            shell.store.update(cx, |s, cx| {
                s.workspaces.push(flux_protocol::Workspace {
                    id: "ws-other".into(),
                    project_id: "p-other".into(),
                    name: "outro".into(),
                    path: "/tmp/outro".into(),
                    branch: None,
                    is_worktree: false,
                });
                cx.notify();
            });
        });
        draw(vcx);
        let go = |ws: &str, vcx: &mut gpui::VisualTestContext| {
            let ws = ws.to_owned();
            shell.update(vcx, |shell, cx| {
                shell.store.update(cx, |s, cx| {
                    s.workspace = Some(ws);
                    s.active = None;
                    s.focused = None;
                    cx.notify();
                });
            });
            draw(vcx);
        };
        let open = |vcx: &mut gpui::VisualTestContext| shell.read_with(vcx, |s, _| s.review_open);
        let first = shell.read_with(vcx, |s, app| s.store.read(app).focused_workspace());
        let first = first.expect("projeto inicial");
        shell.update(vcx, |shell, cx| shell.open_review(cx));
        draw(vcx);
        go("ws-other", vcx);
        assert!(!open(vcx), "o painel não segue para outro projeto");
        go(&first, vcx);
        assert!(open(vcx), "cada projeto lembra o seu");
    });
}

#[gpui::test]
fn right_click_on_tab_offers_rename(cx: &mut gpui::TestAppContext) {
    with_shell("tab-menu", cx, |shell, vcx| {
        let right_click = |vcx: &mut gpui::VisualTestContext| {
            let tab = vcx.debug_bounds("side-tab-t1").expect("aba t1");
            vcx.simulate_mouse_down(tab.center(), gpui::MouseButton::Right, Default::default());
            vcx.simulate_mouse_up(tab.center(), gpui::MouseButton::Right, Default::default());
            draw(vcx);
        };
        right_click(vcx);
        press(vcx, "escape");
        assert!(shell.read_with(vcx, |s, _| s.tab_menu.is_none()));

        right_click(vcx);
        let item = vcx.debug_bounds("tab-menu-rename").expect("item Renomear");
        vcx.simulate_click(item.center(), Default::default());
        draw(vcx);
        shell.read_with(vcx, |s, _| {
            assert!(s.tab_menu.is_none());
            assert_eq!(s.renaming_tab.as_deref(), Some("t1"));
        });
    });
}

#[gpui::test]
fn closing_the_model_popover_restores_keys(cx: &mut gpui::TestAppContext) {
    with_shell("model-close", cx, |shell, vcx| {
        let close = |vcx: &mut gpui::VisualTestContext| {
            shell.update(vcx, |shell, cx| {
                shell.open_config = None;
                cx.notify();
            });
        };
        focus_model_search(shell, vcx);
        close(vcx);
        assert_question_answers(shell, vcx, "popover fechado");
        focus_model_search(shell, vcx);
        close(vcx);
        assert_keys_return(shell, vcx, "t1", "popover fechado");
    });
}

#[gpui::test]
fn leaving_a_focused_input_behind_restores_keys(cx: &mut gpui::TestAppContext) {
    with_shell("switch", cx, |shell, vcx| {
        shell.update(vcx, |shell, cx| {
            shell.store.update(cx, |s, cx| {
                s.workspaces.push(flux_protocol::Workspace {
                    id: "ws2".into(),
                    project_id: "p1".into(),
                    name: "outro".into(),
                    path: "/tmp/p2".into(),
                    branch: None,
                    is_worktree: true,
                });
                s.terminals.push(flux_protocol::TerminalInfo {
                    id: "term-2".into(),
                    workspace_id: Some("ws2".into()),
                    title: "zsh".into(),
                    cwd: "/tmp/p2".into(),
                    state: flux_protocol::AgentState::Idle,
                    exit_code: None,
                    message: None,
                });
                s.screens
                    .insert("term-2".into(), crate::state::Screen::default());
                cx.notify();
            });
        });
        let select = |vcx: &mut gpui::VisualTestContext, id: &'static str| {
            shell.update(vcx, |shell, cx| {
                shell.store.update(cx, |s, cx| s.select_tab(id, cx));
                cx.notify();
            });
            draw(vcx);
        };
        focus_model_search(shell, vcx);
        select(vcx, "term-2");
        assert_keys_return(shell, vcx, "term-2", "troca de aba com busca aberta");

        shell.update(vcx, |shell, _| shell.open_config = None);
        select(vcx, "t1");
        start_rename(shell, vcx);
        select(vcx, "term-2");
        assert_keys_return(shell, vcx, "term-2", "troca de aba renomeando");
        assert!(shell.read_with(vcx, |s, _| s.renaming_tab.is_none()));

        for key in ["escape", "enter"] {
            select(vcx, "t1");
            // A troca de aba descarta a tela oculta: recria para o controle do PTY.
            shell.update(vcx, |shell, cx| {
                shell.store.update(cx, |s, _| {
                    s.screens
                        .insert("t1".into(), crate::state::Screen::default());
                });
            });
            start_rename(shell, vcx);
            press(vcx, key);
            assert_question_answers(shell, vcx, key);
            assert_keys_return(shell, vcx, "t1", key);
        }
    });
}

#[gpui::test]
fn sidebar_terminal_drops_terminal_context_under_modals(cx: &mut gpui::TestAppContext) {
    with_shell("sidebar-term", cx, |shell, vcx| {
        vcx.update(|window, app| {
            shell.update(app, |shell, cx| {
                shell.store.update(cx, |s, cx| {
                    s.terminals.push(flux_protocol::TerminalInfo {
                        id: "side-1".into(),
                        workspace_id: Some("ws1".into()),
                        title: "zsh".into(),
                        cwd: "/tmp/p1".into(),
                        state: flux_protocol::AgentState::Idle,
                        exit_code: None,
                        message: None,
                    });
                    s.sidebar_terminals.insert("ws1".into(), "side-1".into());
                    s.active_sidebar_terminal = Some("side-1".into());
                    s.screens
                        .insert("side-1".into(), crate::state::Screen::default());
                    cx.notify();
                });
                shell.set_right_panel_mode(RightPanelMode::Terminal, window, cx);
                shell.open_review(cx);
            });
        });
        draw(vcx);
        vcx.update(|window, app| {
            let focus = shell.read(app).sidebar_terminal_focus.clone();
            focus.focus(window, app);
        });
        draw(vcx);
        let terminal = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, _| {
                let stack = window.context_stack();
                eprintln!("context_stack={stack:?}");
                stack.iter().any(|c| c.contains(super::TERMINAL_CONTEXT))
            })
        };
        assert!(terminal(vcx), "terminal lateral deve ter TERMINAL_CONTEXT");
        shell.update(vcx, |shell, cx| {
            shell.usage_open = true;
            cx.notify();
        });
        draw(vcx);
        vcx.update(|window, app| {
            assert!(shell.read(app).sidebar_terminal_focus.is_focused(window));
        });
        assert!(!terminal(vcx), "modal não pode manter TERMINAL_CONTEXT");
    });
}

#[gpui::test]
fn environment_chip_opens_the_card_with_the_project_places(cx: &mut gpui::TestAppContext) {
    with_shell("env-card", cx, |shell, vcx| {
        shell.update(vcx, |shell, cx| {
            shell.store.update(cx, |s, cx| {
                s.workspaces[0].branch = Some("main".into());
                cx.notify();
            });
        });
        draw(vcx);
        assert!(vcx.debug_bounds("env-card").is_none());
        let chip = vcx.debug_bounds("env-chip").expect("marcador de ambiente");
        vcx.simulate_click(chip.center(), gpui_kit::Modifiers::default());
        draw(vcx);
        let card = vcx.debug_bounds("env-card").expect("seletor");
        let chip = vcx.debug_bounds("env-chip").expect("marcador");
        assert!(
            card.bottom() <= chip.top(),
            "o seletor abre acima do marcador"
        );
        // Clicar no marcador de novo fecha.
        vcx.simulate_click(chip.center(), gpui_kit::Modifiers::default());
        draw(vcx);
        assert!(vcx.debug_bounds("env-card").is_none());
    });
}

#[gpui::test]
fn only_an_empty_chat_offers_the_worktree_switch(cx: &mut gpui::TestAppContext) {
    with_shell("env-worktree", cx, |shell, vcx| {
        shell.update(vcx, |shell, cx| {
            shell.store.update(cx, |s, cx| {
                s.workspaces[0].branch = Some("main".into());
                s.branches.insert(
                    "p1".into(),
                    vec![("main".into(), None), ("feat/x".into(), None)],
                );
                s.chats.insert("t1".into(), crate::state::Chat::default());
                cx.notify();
            });
        });
        draw(vcx);
        let chip = vcx.debug_bounds("env-chip").expect("marcador");
        vcx.simulate_click(chip.center(), gpui_kit::Modifiers::default());
        draw(vcx);
        assert!(
            vcx.debug_bounds("env-branch-0").is_none(),
            "chave desligada"
        );
        let switch = vcx.debug_bounds("env-card-worktree").expect("chave");
        vcx.simulate_click(switch.center(), gpui_kit::Modifiers::default());
        draw(vcx);
        assert!(vcx.debug_bounds("env-branch-0").is_some());
        // Com mensagem na conversa, a pasta fica fixa.
        shell.update(vcx, |shell, cx| {
            shell.store.update(cx, |s, cx| {
                s.chats
                    .get_mut("t1")
                    .unwrap()
                    .turns
                    .push(Default::default());
                cx.notify();
            });
            cx.notify();
        });
        draw(vcx);
        assert!(vcx.debug_bounds("env-card-worktree").is_none());
        assert!(vcx.debug_bounds("env-branch-0").is_none());
    });
}

#[gpui::test]
fn returning_to_a_tab_keeps_the_conversation_at_the_end(cx: &mut gpui::TestAppContext) {
    with_shell("tab-scroll", cx, |shell, vcx| {
        shell.update(vcx, |shell, cx| {
            shell.store.update(cx, |s, cx| {
                let mut other = s.threads[0].clone();
                other.id = "t2".into();
                s.threads.push(other);
                for id in ["t1", "t2"] {
                    let turns = (1..=12)
                        .map(|number| crate::state::Turn {
                            number,
                            prompt: format!("pergunta {number}"),
                            items: vec![crate::state::Item::Text(
                                "Um parágrafo de **resposta**.\n\n".repeat(200),
                            )],
                            ..Default::default()
                        })
                        .collect();
                    let chat = crate::state::Chat {
                        turns,
                        version: 1,
                        ..Default::default()
                    };
                    s.chats.insert(id.into(), chat);
                }
                cx.notify();
            });
        });
        let select = |id: &'static str, vcx: &mut gpui::VisualTestContext| {
            shell.update(vcx, |shell, cx| {
                shell.store.update(cx, |s, cx| s.select_tab(id, cx));
                cx.notify();
            });
            for _ in 0..4 {
                draw(vcx);
            }
        };
        let distance = |vcx: &mut gpui::VisualTestContext| {
            shell.read_with(vcx, |shell, _app| {
                let composer = &shell.composers["t1"];
                (composer.distance_to_bottom(), composer.is_pinned())
            })
        };
        select("t1", vcx);
        select("t2", vcx);
        select("t1", vcx);
        let (left, pinned) = distance(vcx);
        assert!(pinned && left < px(1.), "faltam {left:?}, pinned={pinned}");

        // Mesmo quem saiu da aba lendo o começo volta para o fim.
        shell.update(vcx, |shell, cx| {
            shell.composers["t1"].scroll_to_top();
            cx.notify();
        });
        draw(vcx);
        assert!(!distance(vcx).1, "rolar para cima solta o acompanhamento");
        select("t2", vcx);
        select("t1", vcx);
        let (left, pinned) = distance(vcx);
        assert!(pinned && left < px(1.), "faltam {left:?}, pinned={pinned}");

        // Um passo da roda anda aos poucos e termina no passo inteiro.
        let start = std::time::Instant::now();
        let mut travelled = Vec::new();
        shell.update(vcx, |shell, _| {
            let composer = shell.composers.get_mut("t1").unwrap();
            assert!(composer.wheel(px(300.), start));
            for frame in 1..=100 {
                let more = composer.glide(start + std::time::Duration::from_millis(16 * frame));
                travelled.push(composer.distance_to_bottom());
                if !more {
                    break;
                }
            }
        });
        assert!(
            travelled[0] > px(0.) && travelled[0] < px(60.),
            "{travelled:?}"
        );
        assert!(travelled.is_sorted(), "{travelled:?}");
        assert!(
            (*travelled.last().unwrap() - px(300.)).abs() < px(1.),
            "{travelled:?}"
        );
        draw(vcx);
        assert!(!distance(vcx).1, "subir solta o acompanhamento");

        // O evento da roda não salta: só vira movimento nos quadros seguintes.
        shell.update(vcx, |shell, cx| {
            // `with_shell` liga o movimento reduzido, em que a roda salta como antes.
            shell.set_reduced_motion(false, cx);
            shell.composers.get_mut("t1").unwrap().jump_to_bottom();
            cx.notify();
        });
        draw(vcx);
        let center = vcx.update(|window, _| {
            let size = window.viewport_size();
            gpui::point(size.width / 2., size.height / 2.)
        });
        vcx.simulate_event(gpui::ScrollEvent {
            position: center,
            delta: gpui::ScrollDelta::Lines(gpui::point(0., 3.)),
            ..Default::default()
        });
        let (left, pinned) = distance(vcx);
        assert!(!pinned && left < px(1.), "saltou {left:?}, pinned={pinned}");
    });
}

#[gpui::test]
fn the_login_terminal_accepts_a_pasted_code(cx: &mut gpui::TestAppContext) {
    with_shell("paste", cx, |shell, vcx| {
        for section in [SettingsSection::Providers, SettingsSection::Flux] {
            arm_login(shell, vcx);
            shell.update(vcx, |shell, cx| {
                shell.settings_section = section;
                shell.store.update(cx, |s, cx| {
                    s.screens
                        .insert("login-1".into(), crate::state::Screen::default());
                    cx.notify();
                });
            });
            draw(vcx);
            vcx.update(|_, app| {
                app.write_to_clipboard(gpui_kit::ClipboardItem::new_string("codigo-123".into()))
            });
            let pasted = |messages: &[serde_json::Value]| {
                messages.iter().any(|m| {
                    m["method"] == "terminal.input"
                        && m["params"]["id"] == "login-1"
                        // base64 de "codigo-123"
                        && m["params"]["data"] == "Y29kaWdvLTEyMw=="
                })
            };

            sent(shell, vcx);
            let bounds = vcx.debug_bounds("login-paste").expect("botão de colar");
            vcx.simulate_click(bounds.center(), gpui::Modifiers::default());
            draw(vcx);
            let messages = sent(shell, vcx);
            assert!(pasted(&messages), "botão: {messages:?}");

            vcx.simulate_keystrokes("ctrl-v");
            draw(vcx);
            let messages = sent(shell, vcx);
            assert!(pasted(&messages), "ctrl-v: {messages:?}");
        }
    });
}

#[gpui::test]
fn an_api_key_pastes_into_a_masked_field_and_goes_only_to_the_daemon(
    cx: &mut gpui::TestAppContext,
) {
    with_shell("flux-key", cx, |shell, vcx| {
        shell.update(vcx, |shell, cx| {
            shell.settings_open = true;
            shell.settings_section = crate::blocks::settings::SettingsSection::Flux;
            shell.flux_form.use_key = true;
            shell.flux_form.provider = "opencode";
            shell.store.update(cx, |s, _| s.ui_privileged = true);
            cx.notify();
        });
        draw(vcx);
        let _ = sent(shell, vcx);
        vcx.write_to_clipboard(gpui::ClipboardItem::new_string(" chave-de-teste\n".into()));
        let field = vcx.debug_bounds("flux-key").unwrap();
        vcx.simulate_click(field.center(), gpui::Modifiers::none());
        draw(vcx);
        press(vcx, "ctrl-v");
        shell.update(vcx, |shell, cx| {
            let value = shell.flux_form.key.read(cx).value();
            assert_eq!(value.trim(), "chave-de-teste", "Ctrl+V colou");
        });
        press(vcx, "enter");
        let messages = sent(shell, vcx);
        let request = messages
            .iter()
            .find(|m| m["method"] == "acp.flux_set_key")
            .expect("a chave vai ao daemon");
        assert_eq!(request["params"]["provider"], "opencode");
        assert_eq!(request["params"]["key"], "chave-de-teste");
        assert!(messages.iter().all(|m| m["method"] != "terminal.input"));
        shell.update(vcx, |shell, cx| {
            assert_eq!(shell.flux_form.key.read(cx).value(), "", "some da tela");
        });
    });
}

#[gpui::test]
fn a_new_flux_account_refreshes_the_list_and_every_model_is_reachable(
    cx: &mut gpui::TestAppContext,
) {
    with_shell("flux-list", cx, |shell, vcx| {
        let options = |ids: Vec<String>| {
            vec![flux_protocol::ConfigOption {
                id: "model".into(),
                name: "Model".into(),
                category: "model".into(),
                current: String::new(),
                options: ids
                    .into_iter()
                    .map(|id| flux_protocol::ConfigChoice {
                        name: id.clone(),
                        value: id,
                    })
                    .collect(),
            }]
        };
        let account = |id: &str| crate::state::FluxAccount {
            id: id.into(),
            ..Default::default()
        };
        shell.update(vcx, |shell, cx| {
            shell.settings_open = true;
            shell.settings_section = crate::blocks::settings::SettingsSection::Flux;
            shell.store.update(cx, |s, _| {
                s.flux.connections = vec![account("chatgpt"), account("openkodo")];
                s.model_cache
                    .insert("flux".into(), options(vec!["chatgpt:a".into()]));
                assert!(s.flux_models_outdated(), "falta a conta nova");
                let all = (0..60).map(|n| format!("openkodo:m{n}"));
                let all = std::iter::once("chatgpt:a".to_owned()).chain(all);
                s.model_cache.insert("flux".into(), options(all.collect()));
                assert!(!s.flux_models_outdated());
                let mut old = options(vec!["chatgpt:a".into()]);
                old[0].current = "chatgpt:a".into();
                s.refresh_flux_choices(&mut old);
                assert_eq!(
                    (old[0].options.len(), old[0].current.as_str()),
                    (61, "chatgpt:a")
                );
            });
            cx.notify();
        });
        draw(vcx);
        let list = vcx.debug_bounds("flux-models").unwrap();
        assert!(list.size.height <= px(280.), "a lista tem altura limitada");
        shell.update(vcx, |shell, _| {
            assert!(
                shell.flux_form.scroll.max_offset().y > px(0.),
                "o resto se alcança rolando"
            );
        });
    });
}

#[gpui::test]
fn the_mention_menu_opens_above_the_composer_even_when_it_grows(cx: &mut gpui::TestAppContext) {
    with_shell("mention-above", cx, |shell, vcx| {
        for text in ["@", "uma\nduas\ntrês\nquatro\ncinco\n#"] {
            shell.update_in(vcx, |shell, window, cx| {
                let input = shell.composers["t1"].input.clone();
                input.update(cx, |input, cx| {
                    input.set_value(text, window, cx);
                    let end = gpui_kit::component::input::Position::new(
                        text.lines().count() as u32 - 1,
                        text.lines().last().unwrap().len() as u32,
                    );
                    input.set_cursor_position(end, window, cx);
                });
                cx.notify();
            });
            draw(vcx);
            let menu = vcx.debug_bounds("mention-menu").expect("o menu abre");
            let bar = vcx.debug_bounds("composer-box").unwrap();
            assert!(
                menu.bottom() <= bar.top(),
                "{text:?}: menu {menu:?} sobre a caixa {bar:?}"
            );
        }
    });
}

#[gpui::test]
fn the_split_button_adds_a_pane_per_click_up_to_four(cx: &mut gpui::TestAppContext) {
    with_shell("split", cx, |shell, vcx| {
        shell.update(vcx, |shell, cx| {
            shell.store.update(cx, |s, cx| {
                // Conversas de outro projeto não podem contar como painéis deste.
                for n in 0..5 {
                    let mut other = s.threads[0].clone();
                    other.id = format!("outro{n}");
                    other.workspace_id = "ws-outro".into();
                    s.threads.push(other);
                }
                for expected in 2..=4u8 {
                    let _ = s.take_sent_messages();
                    s.toggle_split(cx);
                    assert_eq!(s.pane_count, expected);
                    let sent = s.take_sent_messages();
                    assert!(
                        sent.iter().any(|m| m["method"] == "terminal.create"),
                        "o painel {expected} pede um terminal"
                    );
                    // O daemon responde com o terminal criado.
                    let mut tab = s.threads[0].clone();
                    tab.id = format!("novo{expected}");
                    s.threads.push(tab);
                    assert_eq!(s.visible().len(), usize::from(expected));
                }
                s.toggle_split(cx);
                assert_eq!((s.pane_count, s.visible().len()), (1, 1));
            });
        });
    });
}

#[gpui::test]
fn opening_something_new_never_splits_the_screen(cx: &mut gpui::TestAppContext) {
    with_shell("novo-sem-dividir", cx, |shell, vcx| {
        shell.update(vcx, |shell, cx| {
            shell.store.update(cx, |s, _| {
                // Sobrou de uma divisão em outro projeto: aqui só há um painel na tela.
                s.pane_count = 4;
                assert_eq!(s.visible().len(), 1);
                let mut chat = s.threads[0].clone();
                chat.id = "conversa-nova".into();
                let workspace = Some(chat.workspace_id.clone());
                s.threads.push(chat);
                s.focus_new_tab("conversa-nova", workspace);
                assert_eq!(s.visible(), ["conversa-nova"]);
                assert_eq!(s.pane_count, 1);
            });
        });
    });
}

#[gpui::test]
fn minimized_changes_live_in_the_header_and_many_files_keep_their_height(
    cx: &mut gpui::TestAppContext,
) {
    with_shell("git-many", cx, |shell, vcx| {
        shell.update(vcx, |shell, cx| {
            shell.store.update(cx, |s, cx| {
                s.ws_status = std::sync::Arc::new(flux_protocol::WorkspaceStatus {
                    branch: Some("main".into()),
                    changes: (0..60)
                        .map(|i| flux_protocol::FileChange {
                            path: format!("src/muito/fundo/arquivo_{i}.rs"),
                            status: "M".into(),
                            unpushed: false,
                        })
                        .collect(),
                    unpushed_commits: 0,
                    agent: None,
                });
                cx.notify();
            });
        });
        draw(vcx);
        let pill = vcx.debug_bounds("diff-card-pill").expect("pílula");
        let header = vcx.debug_bounds("tabbar-root").expect("cabeçalho");
        assert!(header.contains(&pill.center()), "{header:?} {pill:?}");

        vcx.simulate_click(pill.center(), Default::default());
        draw(vcx);
        assert!(vcx.debug_bounds("diff-card-pill").is_none());
        let first = vcx.debug_bounds("diff-card-file-0").expect("linha 0");
        let second = vcx.debug_bounds("diff-card-file-1").expect("linha 1");
        assert!(first.size.height >= px(24.), "{first:?}");
        assert!(second.origin.y >= first.bottom(), "{first:?} {second:?}");
        // O card não cresce com a quantidade de arquivos.
        let body = vcx.debug_bounds("diff-card-body").expect("card");
        assert!(body.size.height < px(420.), "{body:?}");
        // Só as linhas visíveis são montadas.
        assert!(vcx.debug_bounds("diff-card-file-59").is_none());
    });
}

#[gpui::test]
fn sidebar_folds_a_project_and_the_whole_section(cx: &mut gpui::TestAppContext) {
    with_shell("side-fold", cx, |shell, vcx| {
        shell.update(vcx, |shell, cx| {
            shell.store.update(cx, |s, cx| {
                s.projects = vec![flux_protocol::Project {
                    id: "p1".into(),
                    name: "p1".into(),
                    root_path: "/tmp/p1".into(),
                }];
                s.workspaces = vec![flux_protocol::Workspace {
                    id: "w1".into(),
                    project_id: "p1".into(),
                    name: "main".into(),
                    branch: Some("main".into()),
                    path: "/tmp/p1".into(),
                    is_worktree: false,
                }];
                s.threads = vec![flux_protocol::Thread {
                    id: "t1".into(),
                    workspace_id: "w1".into(),
                    provider_id: "codex".into(),
                    title: "conversa".into(),
                    mode: "ask".into(),
                    state: flux_protocol::AgentState::Done,
                }];
                cx.notify();
            });
        });
        draw(vcx);
        let click = |vcx: &mut gpui::VisualTestContext, id: &'static str| {
            let bounds = vcx.debug_bounds(id).unwrap_or_else(|| panic!("{id}"));
            vcx.simulate_click(bounds.center(), Default::default());
            draw(vcx);
        };
        assert!(vcx.debug_bounds("side-tab-t1").is_some());
        // As ações do hover não tiram espaço do nome: flutuam sobre ele.
        let row = vcx.debug_bounds("project-p1").unwrap();
        let fold = vcx.debug_bounds("fold-project-p1").unwrap();
        let remove = vcx.debug_bounds("rm-project-p1").unwrap();
        assert!(remove.right() <= fold.left() && remove.left() > row.center().x - px(20.));
        click(vcx, "fold-project-p1");
        assert!(vcx.debug_bounds("side-tab-t1").is_none());
        assert!(crate::prefs::UiPrefs::load().closed_projects == ["p1"]);
        click(vcx, "fold-project-p1");
        assert!(vcx.debug_bounds("side-tab-t1").is_some());

        click(vcx, "projects-section");
        assert!(vcx.debug_bounds("project-p1").is_none());
        assert!(vcx.debug_bounds("side-tab-t1").is_none());
        assert!(crate::prefs::UiPrefs::load().projects_section_closed);
        click(vcx, "projects-section");
        assert!(vcx.debug_bounds("project-p1").is_some());
    });
}

#[gpui::test]
fn closing_the_diff_review_removes_it_at_once(cx: &mut gpui::TestAppContext) {
    with_shell("diff-close", cx, |shell, vcx| {
        shell.update(vcx, |shell, cx| shell.open_diff_modal(None, cx));
        draw(vcx);
        shell.update(vcx, |shell, cx| {
            shell.close_diff_modal(cx);
            assert!(!shell.diff_modal_open, "esperou a animação de saída");
        });
        draw(vcx);
        assert!(vcx.debug_bounds("diff-modal-box").is_none());
    });
}

/// Responde ao último pedido de `method` como o daemon faria.
fn reply(
    shell: &Entity<Shell>,
    vcx: &mut gpui::VisualTestContext,
    method: &str,
    result: serde_json::Value,
) -> serde_json::Value {
    let request = sent(shell, vcx)
        .into_iter()
        .rev()
        .find(|m| m["method"] == method)
        .unwrap_or_else(|| panic!("sem pedido {method}"));
    shell.update(vcx, |shell, cx| {
        shell.store.update(cx, |s, cx| {
            s.on_message(serde_json::json!({"id": request["id"], "result": result}));
            cx.notify();
        });
        cx.notify();
    });
    draw(vcx);
    request
}

fn tap(vcx: &mut gpui::VisualTestContext, id: &'static str) {
    let at = vcx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("{id}"))
        .center();
    vcx.simulate_click(at, Default::default());
    draw(vcx);
}

#[gpui::test]
fn github_tab_merges_only_after_confirming_and_never_sends_to_the_agent(
    cx: &mut gpui::TestAppContext,
) {
    with_shell("github-tab", cx, |shell, vcx| {
        shell.update_in(vcx, |shell, window, cx| {
            shell.store.update(cx, |s, _| s.ui_privileged = true);
            shell.set_right_panel_mode(RightPanelMode::Github, window, cx);
            shell.open_review(cx);
        });
        draw(vcx);
        let pr = serde_json::json!({
            "number": 7, "title": "Aba nova", "author": "outra", "branch": "f", "url": "u",
            "state": "OPEN", "draft": false, "checks": "failed", "review": ""
        });
        reply(
            shell,
            vcx,
            "github.overview",
            serde_json::json!({
                "repo": {"slug": "o/r", "url": "u", "viewer": "eu",
                         "merge_methods": ["squash", "rebase"]},
                "problem": null, "open": [pr], "merged": [], "issues": [], "runs": []
            }),
        );
        tap(vcx, "gh-pr-7");
        let request = reply(
            shell,
            vcx,
            "github.pull",
            serde_json::json!({
                "number": 7, "title": "Aba nova", "body": "", "url": "u", "state": "OPEN",
                "draft": false, "author": "outra", "branch": "f", "base": "main",
                "head": "abc", "additions": 1, "deletions": 0, "mergeable": "MERGEABLE",
                "commits": [], "files": [], "comments": [],
                "checks": [{"name": "test", "state": "failed", "seconds": 3, "url": null}]
            }),
        );
        assert_eq!(request["params"]["repo"], "o/r");

        // Enviar ao agente só preenche o campo: quem manda é o usuário.
        tap(vcx, "gh-fix-ci");
        reply(
            shell,
            vcx,
            "github.prompt",
            serde_json::json!({"prompt": "corrija o CI"}),
        );
        draw(vcx);
        let draft = shell.read_with(vcx, |shell, cx| {
            shell.composers["t1"].input.read(cx).value().to_string()
        });
        assert_eq!(draft, "corrija o CI");
        assert!(!sent(shell, vcx).iter().any(|m| m["method"] == "acp.prompt"));

        tap(vcx, "gh-merge");
        assert!(
            sent(shell, vcx)
                .iter()
                .all(|m| m["method"] != "github.action")
        );
        press(vcx, "escape");
        draw(vcx);
        assert!(
            vcx.debug_bounds("gh-confirm-ok").is_none(),
            "Esc não fechou"
        );
        tap(vcx, "gh-merge");
        tap(vcx, "gh-method-1");
        tap(vcx, "gh-confirm-ok");
        let action = sent(shell, vcx)
            .into_iter()
            .find(|m| m["method"] == "github.action")
            .expect("merge");
        assert_eq!(
            action["params"]["action"],
            serde_json::json!({"kind": "merge", "number": 7, "method": "rebase", "head": "abc"})
        );
    });
}

fn github_overview(review: &str) -> serde_json::Value {
    serde_json::json!({
        "repo": {"slug": "o/r", "url": "u", "viewer": "eu",
                 "merge_methods": ["squash", "rebase"]},
        "problem": null,
        "open": [{
            "number": 7, "title": "Aba nova", "author": "outra", "branch": "f", "url": "u",
            "state": "OPEN", "draft": false, "checks": "failed", "review": review
        }],
        "merged": [], "issues": [], "runs": []
    })
}

fn github_pull() -> serde_json::Value {
    serde_json::json!({
        "number": 7, "title": "Aba nova", "body": "", "url": "u", "state": "OPEN",
        "draft": false, "author": "outra", "branch": "f", "base": "main",
        "head": "abc", "additions": 1, "deletions": 0, "mergeable": "MERGEABLE",
        "commits": [], "files": [], "comments": [],
        "checks": [{"name": "test", "state": "failed", "seconds": 3, "url": null}]
    })
}

fn open_github_tab(shell: &Entity<Shell>, vcx: &mut gpui::VisualTestContext) {
    shell.update_in(vcx, |shell, window, cx| {
        shell.store.update(cx, |s, _| s.ui_privileged = true);
        shell.set_right_panel_mode(RightPanelMode::Github, window, cx);
        shell.open_review(cx);
    });
    draw(vcx);
}

#[gpui::test]
fn github_review_sends_to_the_chat_and_quote_only_fills_the_composer(
    cx: &mut gpui::TestAppContext,
) {
    with_shell("github-review", cx, |shell, vcx| {
        open_github_tab(shell, vcx);
        reply(shell, vcx, "github.overview", github_overview(""));
        tap(vcx, "gh-pr-7");
        reply(shell, vcx, "github.pull", github_pull());

        tap(vcx, "gh-quote-pr");
        reply(
            shell,
            vcx,
            "github.prompt",
            serde_json::json!({"prompt": "Referência: PR #7"}),
        );
        let draft = shell.read_with(vcx, |shell, cx| {
            shell.composers["t1"].input.read(cx).value().to_string()
        });
        assert_eq!(draft, "Referência: PR #7");
        assert!(!sent(shell, vcx).iter().any(|m| m["method"] == "acp.prompt"));

        tap(vcx, "gh-review-pr");
        let prompt = reply(
            shell,
            vcx,
            "github.prompt",
            serde_json::json!({"prompt": "Revise o PR #7"}),
        );
        assert_eq!(prompt["params"]["kind"], "review_pr");
        let sent_now = sent(shell, vcx);
        let acp = sent_now
            .iter()
            .find(|m| m["method"] == "acp.prompt")
            .expect("revisão enviada");
        assert_eq!(acp["params"]["text"], "Revise o PR #7");
        assert!(vcx.debug_bounds("gh-review-card-7").is_some());
        assert!(vcx.debug_bounds("gh-card-approve-7").is_some());

        tap(vcx, "gh-card-approve-7");
        assert!(
            sent(shell, vcx)
                .iter()
                .all(|m| m["method"] != "github.action")
        );
        tap(vcx, "gh-confirm-ok");
        let action = sent(shell, vcx)
            .into_iter()
            .find(|m| m["method"] == "github.action")
            .expect("aprovação");
        assert_eq!(
            action["params"]["action"],
            serde_json::json!({"kind": "review", "number": 7, "head": "abc", "event": "APPROVE", "body": ""})
        );
    });
}

#[gpui::test]
fn github_approved_pr_leaves_the_open_list_at_once(cx: &mut gpui::TestAppContext) {
    with_shell("github-approved", cx, |shell, vcx| {
        open_github_tab(shell, vcx);
        reply(shell, vcx, "github.overview", github_overview(""));
        assert!(vcx.debug_bounds("gh-pr-7").is_some());
        tap(vcx, "gh-pr-7");
        reply(shell, vcx, "github.pull", github_pull());
        tap(vcx, "gh-approve");
        tap(vcx, "gh-confirm-ok");
        reply(shell, vcx, "github.action", serde_json::json!({}));
        tap(vcx, "gh-back");
        assert!(
            vcx.debug_bounds("gh-pr-7").is_none(),
            "PR aprovado ainda aparece em abertos"
        );
        tap(vcx, "gh-show-approved");
        assert!(vcx.debug_bounds("gh-pr-7").is_some());
    });
}

#[gpui::test]
fn github_watch_warns_about_a_new_ci_failure(cx: &mut gpui::TestAppContext) {
    with_shell("github-watch", cx, |shell, vcx| {
        let item = |failed: bool| {
            serde_json::json!([{"repo": "o/r", "number": 7, "title": "Aba nova",
                                "state": "OPEN", "ci_failed": failed, "review": null}])
        };
        let poll = |vcx: &mut gpui::VisualTestContext| {
            shell.update(vcx, |shell, cx| {
                shell.store.update(cx, |s, _| {
                    s.ui_privileged = true;
                    s.gh.invalidate();
                    s.poll_github();
                });
            });
        };
        poll(vcx);
        reply(shell, vcx, "github.watch", item(false));
        poll(vcx);
        reply(shell, vcx, "github.watch", item(true));
        shell.read_with(vcx, |shell, app| {
            let store = shell.store.read(app);
            assert_eq!(store.plugin_toasts.len(), 1);
            assert!(store.gh.unseen);
        });
        assert!(
            sent(shell, vcx)
                .iter()
                .any(|m| m["method"] == "github.alert")
        );
    });
}

#[gpui::test]
fn steps_show_progress_while_running_and_leave_after(cx: &mut gpui::TestAppContext) {
    with_shell("steps", cx, |shell, vcx| {
        let apply = |vcx: &mut gpui::VisualTestContext, kind: &'static str, data| {
            shell.update(vcx, |shell, cx| {
                shell.store.update(cx, |s, cx| {
                    s.chats.get_mut("t1").unwrap().apply(kind, 1, &data);
                    cx.notify();
                });
                cx.notify();
            });
            draw(vcx);
        };
        apply(
            vcx,
            "turn_started",
            serde_json::json!({"prompt": "corrige"}),
        );
        apply(
            vcx,
            "plan",
            serde_json::json!({"entries": [
                {"content": "ler", "status": "completed"},
                {"content": "corrigir", "status": "in_progress"},
                {"content": "testar", "status": "pending"}
            ]}),
        );
        assert!(vcx.debug_bounds("steps-float").is_some(), "sem painel");
        assert!(vcx.debug_bounds("side-steps-t1").is_some());
        // Nasce aberto, e a conversa cede o canto a ele.
        let card = vcx.debug_bounds("plan-card").expect("cartão");
        let composer = vcx.debug_bounds("composer-box").expect("campo");
        assert!(card.bottom() < composer.top());
        assert!(composer.right() <= card.left(), "painel sobre a conversa");
        assert!(vcx.debug_bounds("steps-list-1").is_some(), "nasceu fechado");
        tap(vcx, "steps-head-1");
        assert!(
            vcx.debug_bounds("steps-list-1").is_none(),
            "não virou pílula"
        );
        let wide = vcx.debug_bounds("composer-box").expect("campo");
        assert!(wide.left() > composer.left(), "a conversa não voltou");

        shell.update(vcx, |shell, cx| {
            shell.store.update(cx, |s, cx| {
                let chat = s.chats.get_mut("t1").unwrap();
                chat.apply_live("turn_finished", 1, &serde_json::json!({}));
                cx.notify();
            });
            cx.notify();
        });
        draw(vcx);
        assert!(vcx.debug_bounds("steps-float").is_none());
        assert!(vcx.debug_bounds("steps-leaving").is_some(), "sumiu de vez");
        assert!(vcx.debug_bounds("side-steps-t1").is_none());
        assert!(
            vcx.debug_bounds("steps-record-1").is_none(),
            "etapas repetidas na conversa"
        );
    });
}

#[gpui::test]
fn answered_questions_keep_the_width_of_the_composer(cx: &mut gpui::TestAppContext) {
    with_shell("answered-width", cx, |shell, vcx| {
        shell.update(vcx, |shell, cx| {
            shell.store.update(cx, |s, cx| {
                s.answered_question_times
                    .insert("q1".into(), std::time::Instant::now());
                s.answered_questions.insert(
                    "t1".into(),
                    vec![flux_protocol::QuestionResponse {
                        request_id: "q1".into(),
                        answers: Vec::new(),
                        cancelled: false,
                    }],
                );
                cx.notify();
            });
            cx.notify();
        });
        draw(vcx);
        let summaries = vcx.debug_bounds("chat-summaries").expect("resumos");
        let composer = vcx.debug_bounds("composer-box").expect("campo");
        assert!(summaries.size.height > px(0.), "sem cartão");
        assert_eq!(summaries.size.width, composer.size.width + px(40.));
    });
}

#[gpui::test]
fn files_panel_shows_image_instead_of_binary_notice(cx: &mut gpui::TestAppContext) {
    with_shell("file-image", cx, |shell, vcx| {
        shell.update_in(vcx, |shell, window, cx| {
            shell.open_workspace_file("ws1".into(), "cena.png".into(), window, cx);
            shell.store.update(cx, |s, cx| {
                s.ws_file_ws = Some("ws1".into());
                s.ws_file = Some(std::sync::Arc::new(flux_protocol::FileContent {
                    path: "cena.png".into(),
                    content: String::new(),
                    truncated: false,
                    binary: true,
                    utf8_valid: false,
                    version: None,
                    readonly_reason: None,
                }));
                cx.notify();
            });
        });
        draw(vcx);
        assert!(vcx.debug_bounds("rev-file-image").is_some(), "sem imagem");
    });
}

#[gpui::test]
fn steps_panel_sits_below_the_open_changes_card(cx: &mut gpui::TestAppContext) {
    with_shell("steps-docked", cx, |shell, vcx| {
        shell.update(vcx, |shell, cx| {
            shell.prefs.diff_card_open = true;
            shell.store.update(cx, |s, cx| {
                s.ws_status = std::sync::Arc::new(flux_protocol::WorkspaceStatus {
                    branch: Some("main".into()),
                    changes: vec![flux_protocol::FileChange {
                        path: "a.rs".into(),
                        status: "M".into(),
                        unpushed: false,
                    }],
                    unpushed_commits: 0,
                    agent: None,
                });
                let chat = s.chats.get_mut("t1").unwrap();
                chat.apply("turn_started", 1, &serde_json::json!({"prompt": "x"}));
                chat.apply(
                    "plan",
                    1,
                    &serde_json::json!({"entries": [
                        {"content": "ler", "status": "in_progress"},
                        {"content": "mudar", "status": "pending"},
                        {"content": "testar", "status": "pending"}
                    ]}),
                );
                cx.notify();
            });
            cx.notify();
        });
        draw(vcx);
        let steps = vcx.debug_bounds("plan-card").expect("etapas");
        let changes = vcx.debug_bounds("diff-card-body").expect("alterações");
        assert!(
            changes.bottom() <= steps.top(),
            "{changes:?} sobre {steps:?}"
        );
        // Mesma largura e mesmas bordas (o corpo do cartão fica dentro da borda de 1px).
        assert_eq!(changes.size.width + px(2.), steps.size.width);
        assert_eq!(changes.left() - px(1.), steps.left());
    });
}
