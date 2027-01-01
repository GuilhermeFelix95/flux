use super::{SettingsSection, Shell};
use flux_protocol::OfficialPlugin;
use gpui::Focusable;
use serde_json::json;

#[gpui::test]
fn update_notice_opens_the_updates_section(cx: &mut gpui::TestAppContext) {
    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    let updater = shell.update(cx, |shell, _| shell.updater.clone());
    updater.update(cx, |u, cx| {
        u.releases = vec![crate::update::Release {
            version: "99.0.0".into(),
            prerelease: false,
            date: "30/12/2026".into(),
            notes: "- Novidade".into(),
            page: "https://github.com/GuilhermeFelix95/flux".into(),
            package: Some(crate::update::Package {
                name: "flux-ade_99.0.0_amd64.deb".into(),
                url: String::new(),
                sha_url: String::new(),
                sig_url: None,
                size: 1,
            }),
        }];
        u.notice = true;
        cx.notify();
    });
    cx.run_until_parked();
    let open = cx
        .debug_bounds("update-open")
        .expect("aviso de versão nova");
    cx.simulate_click(open.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(shell.read_with(cx, |shell, _| shell.settings_open));
    assert!(!updater.read_with(cx, |u, _| u.notice));
    assert!(cx.debug_bounds("check-updates").is_some());
    // Só a versão atual é descrita; não há lista de versões antigas.
    assert!(cx.debug_bounds("current-notes").is_some());
    // Build do repositório não instala pacote.
    assert!(cx.debug_bounds("install-update").is_none());
}

#[gpui::test]
fn closing_settings_returns_to_the_chat_at_once(cx: &mut gpui::TestAppContext) {
    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    shell.update(cx, |shell, cx| {
        shell.open_settings(cx);
        assert!(shell.settings_open);
        shell.close_settings(cx);
        eprintln!("settings_open após fechar: {}", shell.settings_open);
        assert!(!shell.settings_open, "o chat só volta depois de um timer");
    });
}

#[gpui::test]
fn vault_hidden_by_confirm_and_preview_attachment_clears_secret(cx: &mut gpui::TestAppContext) {
    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    shell.update_in(cx, |shell, window, cx| {
        shell.assistant_open = true;
        shell.vault_open = true;
        shell
            .vault_form
            .field_value
            .update(cx, |st, cx| st.set_value("SECRET_CONFIRM_1", window, cx));
        assert!(!shell.vault_hidden_by_overlay());

        shell.confirm = Some(super::ConfirmModal {
            title: "Confirmar",
            detail: "Detalhe",
            confirm_label: "OK",
            destructive: false,
            action: super::ConfirmAction::RestartDaemonForUiAuth,
        });
        assert!(shell.vault_hidden_by_overlay());
        shell.sync_vault_overlay_clear(window, cx);
        assert!(!shell.vault_open, "vault deve fechar quando confirm abre");
        assert!(
            shell.vault_form.field_value.read(cx).value().is_empty(),
            "segredo deve estar limpo quando confirm abre"
        );

        shell.confirm = None;
        shell.vault_open = true;
        shell
            .vault_form
            .field_value
            .update(cx, |st, cx| st.set_value("SECRET_PREVIEW_2", window, cx));
        assert!(!shell.vault_hidden_by_overlay());

        shell.preview_attachment = Some(flux_protocol::ChatAttachment {
            id: "att1".into(),
            label: "img.png".into(),
            kind: "image".into(),
            path: "/tmp/img.png".into(),
            mime_type: "image/png".into(),
            size_bytes: 12,
        });
        assert!(shell.vault_hidden_by_overlay());
        shell.sync_vault_overlay_clear(window, cx);
        assert!(
            !shell.vault_open,
            "vault deve fechar quando preview_attachment abre"
        );
        assert!(
            shell.vault_form.field_value.read(cx).value().is_empty(),
            "segredo deve estar limpo quando preview_attachment abre"
        );
    });
}

#[gpui::test]
fn voice_models_are_visible_in_dedicated_settings(cx: &mut gpui::TestAppContext) {
    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    shell.update(cx, |shell, cx| {
        shell.open_settings(cx);
        shell.set_settings_section(SettingsSection::Voice, cx);
    });
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(cx.debug_bounds("settings-voice-models").is_some());
}

/// Flux Bot e dois bots; `x` espera uma aprovação.
fn hub(cx: &mut gpui::TestAppContext) -> (gpui::Entity<Shell>, &mut gpui::VisualTestContext) {
    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    // Sem animação, o painel já nasce na largura final.
    let store = shell.update(cx, |shell, _| {
        shell.reduced_motion = true;
        shell.store.clone()
    });
    store.update(cx, |store, cx| {
        store.connected = true;
        store.ui_privileged = true;
        store.assistant_thread_id = Some("bot".into());
        for id in ["bot", "x", "y"] {
            let thread = flux_protocol::Thread {
                id: id.into(),
                workspace_id: "ws".into(),
                provider_id: "mock".into(),
                title: id.into(),
                mode: "ask".into(),
                state: flux_protocol::AgentState::Idle,
            };
            store.threads.push(thread.clone());
            if id != "bot" {
                store.bot_threads.push(thread);
            }
            store.chats.entry(id.into()).or_default();
            store.bot_access.insert(id.into(), Some(false));
        }
        let chat = store.chats.get_mut("x").unwrap();
        chat.apply(
            "turn_started",
            1,
            &serde_json::json!({"prompt": "rode os testes"}),
        );
        chat.apply(
            "permission_requested",
            1,
            &serde_json::json!({"request_id": 7, "title": "cargo test"}),
        );
        store.take_sent_messages();
        cx.notify();
    });
    cx.run_until_parked();
    let entry = cx.debug_bounds("flux-assistant-entry").expect("entrada");
    cx.simulate_click(entry.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    (shell, cx)
}

fn click(cx: &mut gpui::VisualTestContext, id: &'static str) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let at = cx.debug_bounds(id).expect(id).center();
    cx.simulate_mouse_move(at, None, gpui::Modifiers::default());
    cx.run_until_parked();
    cx.simulate_click(at, gpui::Modifiers::default());
    cx.run_until_parked();
}

fn sent(shell: &gpui::Entity<Shell>, cx: &mut gpui::VisualTestContext) -> Vec<serde_json::Value> {
    let store = shell.update(cx, |shell, _| shell.store.clone());
    store.update(cx, |store, _| store.take_sent_messages())
}

#[gpui::test]
fn the_bot_hub_is_one_chat_where_an_approval_goes_away_once_answered(
    cx: &mut gpui::TestAppContext,
) {
    let (shell, cx) = hub(cx);
    assert_eq!(cx.update(|_, cx| cx.windows().len()), 1);
    assert!(cx.debug_bounds("bots-all").is_some());
    click(cx, "bots-approve");
    let messages = sent(&shell, cx);
    let request = messages
        .iter()
        .find(|m| m["method"] == "acp.resolve_permission")
        .expect("aprovação");
    assert_eq!(request["params"]["thread_id"], "x");
    assert_eq!(request["params"]["decision"], "approve_once");
    let store = shell.update(cx, |shell, _| shell.store.clone());
    store.update(cx, |store, cx| {
        store.chats.get_mut("x").unwrap().apply(
            "permission_resolved",
            1,
            &serde_json::json!({"request_id": 7, "allowed": true}),
        );
        cx.notify();
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(cx.debug_bounds("bots-approve").is_none());
}

#[gpui::test]
fn picking_a_bot_opens_only_its_chat_and_escape_goes_back(cx: &mut gpui::TestAppContext) {
    let (shell, cx) = hub(cx);
    assert!(cx.debug_bounds("bot-tab-flux").is_none());
    click(cx, "bot-tab-y");
    assert!(cx.debug_bounds("bot-chat").is_some());
    shell.update(cx, |shell, _| {
        assert_eq!(shell.bot_page.as_deref(), Some("y"));
        assert!(shell.composers.contains_key("y"));
    });
    click(cx, "flux-assistant-entry");
    assert!(cx.debug_bounds("bot-chat").is_none());
    click(cx, "bot-tab-y");
    shell.update_in(cx, |shell, window, cx| shell.focus.focus(window, cx));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    shell.update(cx, |shell, _| assert!(!shell.bot_chat_open));
}

#[gpui::test]
fn one_request_goes_to_every_mentioned_bot_in_the_marked_project(cx: &mut gpui::TestAppContext) {
    let (shell, cx) = hub(cx);
    let store = shell.update(cx, |shell, _| shell.store.clone());
    store.update(cx, |store, cx| {
        store.projects.push(flux_protocol::Project {
            id: "proj_1".into(),
            name: "aurora".into(),
            root_path: "/tmp/aurora".into(),
        });
        cx.notify();
    });
    shell.update_in(cx, |shell, window, cx| {
        shell.bots_task.update(cx, |input, cx| {
            input.set_value("@x @y revise #", window, cx)
        });
        shell.bots_typed(cx);
    });
    click(cx, "bots-option-1");
    sent(&shell, cx);
    click(cx, "bots-send");
    let messages = sent(&shell, cx);
    let prompts: Vec<_> = messages
        .iter()
        .filter(|m| m["method"] == "acp.prompt")
        .map(|m| {
            let text = m["params"]["text"].as_str().unwrap();
            assert!(
                text.starts_with("#[flux-project:") && text.ends_with("revise"),
                "{text}"
            );
            m["params"]["thread_id"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(prompts, ["x", "y"]);
    shell.update(cx, |shell, cx| {
        assert!(shell.bots_task.read(cx).value().is_empty());
    });
}

#[gpui::test]
fn a_new_bot_conversation_keeps_the_old_one_folded(cx: &mut gpui::TestAppContext) {
    let (shell, cx) = hub(cx);
    click(cx, "bot-tab-y");
    sent(&shell, cx);
    click(cx, "bot-new-session");
    assert!(
        sent(&shell, cx).iter().any(|m| {
            m["method"] == "acp.thread_new_session" && m["params"]["thread_id"] == "y"
        })
    );
    let store = shell.update(cx, |shell, _| shell.store.clone());
    store.update(cx, |store, cx| {
        let chat = store.chats.get_mut("y").unwrap();
        chat.apply("turn_started", 1, &serde_json::json!({"prompt": "antigo"}));
        chat.turns[0].running = false;
        chat.context_from = 2;
        cx.notify();
    });
    click(cx, "bot-older");
    shell.update(cx, |shell, _| assert!(shell.show_older.contains("y")));
}

#[gpui::test]
fn a_bot_is_created_with_a_chosen_pet_and_can_be_removed(cx: &mut gpui::TestAppContext) {
    let (shell, cx) = hub(cx);
    click(cx, "bot-new");
    shell.update_in(cx, |shell, window, cx| {
        shell
            .bot_name
            .update(cx, |i, cx| i.set_value("Instagram", window, cx));
        shell
            .bot_instructions
            .update(cx, |i, cx| i.set_value("Publique.", window, cx));
    });
    click(cx, "pet-owl");
    sent(&shell, cx);
    click(cx, "bot-form-ok");
    let messages = sent(&shell, cx);
    let request = messages
        .iter()
        .find(|m| m["method"] == "acp.bot_create")
        .expect("criação");
    assert_eq!(request["params"]["parent_thread_id"], "bot");
    assert_eq!(request["params"]["name"], "Instagram");

    click(cx, "rm-bot-y");
    click(cx, "confirm-ok");
    assert!(
        sent(&shell, cx)
            .iter()
            .any(|m| { m["method"] == "acp.thread_delete" && m["params"]["thread_id"] == "y" })
    );
    assert!(cx.debug_bounds("bot-tab-y").is_none());
}

#[gpui::test]
fn a_bot_is_edited_with_its_own_role_and_memory(cx: &mut gpui::TestAppContext) {
    let (shell, cx) = hub(cx);
    shell.update_in(cx, |shell, window, cx| {
        shell.open_edit_bot("y".into(), window, cx)
    });
    assert!(
        sent(&shell, cx)
            .iter()
            .any(|m| m["method"] == "acp.bot_get" && m["params"]["thread_id"] == "y")
    );
    let store = shell.update(cx, |shell, _| shell.store.clone());
    store.update(cx, |store, cx| {
        store.bot_profile = Some(crate::state::BotProfile {
            thread_id: "y".into(),
            role: "Revisor".into(),
            instructions: "Revise PRs.".into(),
            memory: "- Prefere PRs curtos.".into(),
        });
        cx.notify();
    });
    cx.run_until_parked();
    click(cx, "bot-form-ok");
    let messages = sent(&shell, cx);
    let request = messages
        .iter()
        .find(|m| m["method"] == "acp.bot_update")
        .expect("edição");
    assert_eq!(request["params"]["role"], "Revisor");
    assert_eq!(request["params"]["instructions"], "Revise PRs.");
    assert_eq!(request["params"]["memory"], "- Prefere PRs curtos.");
    // O formulário só fecha quando o daemon aceita.
    assert!(cx.debug_bounds("bot-form-ok").is_some());
    store.update(cx, |store, cx| {
        store.bot_saved = true;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("bot-form-ok").is_none());
}

#[gpui::test]
fn the_activity_list_stays_mounted_while_it_closes(cx: &mut gpui::TestAppContext) {
    let (shell, cx) = hub(cx);
    shell.update(cx, |shell, cx| shell.toggle_activity("x-1", cx));
    shell.update(cx, |shell, cx| shell.toggle_activity("x-1", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell.open_activities.contains("x-1"))
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(
            crate::motion::CLOSE_MS + 1,
        ));
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| assert!(shell.open_activities.is_empty()));
}

#[gpui::test]
fn a_subagent_pill_opens_its_own_chat_and_escape_closes_it(cx: &mut gpui::TestAppContext) {
    let (shell, cx) = hub(cx);
    click(cx, "bot-tab-x");
    let store = shell.update(cx, |shell, _| shell.store.clone());
    store.update(cx, |store, cx| {
        let info = serde_json::from_value(serde_json::json!({
            "task_id": "task1", "parent_thread_id": "x", "child_thread_id": "sub1",
            "title": "Tarefa", "role": "Revisor", "provider": "mock",
            "isolation": "shared", "status": "working", "started_at": 100,
        }))
        .unwrap();
        store.subagents.insert("x".into(), vec![info]);
        cx.notify();
    });
    assert!(cx.debug_bounds("agent-window").is_none());
    click(cx, "agent-pill-task1");
    assert!(cx.debug_bounds("agent-window").is_some());
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.agent_window.as_deref(), Some("sub1"));
    });
    // O histórico do subagente é pedido sem abrir aba.
    assert!(
        sent(&shell, cx)
            .iter()
            .any(|m| m["method"] == "acp.thread_history" && m["params"]["thread_id"] == "sub1")
    );
    cx.simulate_keystrokes("escape");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(
            crate::motion::CLOSE_MS + 1,
        ));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(cx.debug_bounds("agent-window").is_none());
}

#[gpui::test]
fn the_collapsed_sidebar_shows_the_project_and_its_chats_on_hover(cx: &mut gpui::TestAppContext) {
    let (shell, cx) = hub(cx);
    shell.update(cx, |shell, cx| {
        shell.store.update(cx, |store, _| {
            store.workspaces.push(flux_protocol::Workspace {
                id: "w1".into(),
                project_id: "p".into(),
                name: "BattleGame".into(),
                branch: None,
                path: "/tmp".into(),
                is_worktree: false,
            });
        });
        shell.collapsed = true;
        shell.show_rail_flyout("w1".into(), 100.);
        cx.notify();
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(cx.debug_bounds("rail-flyout").is_some());
    shell.update(cx, |shell, cx| shell.hide_rail_flyout_later(cx));
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(
            crate::shell::rail_flyout::CLOSE_DELAY_MS + 1,
        ));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(cx.debug_bounds("rail-flyout").is_none());
}

#[gpui::test]
fn a_bot_only_uses_saved_logins_after_the_user_allows_it(cx: &mut gpui::TestAppContext) {
    let (shell, cx) = hub(cx);
    sent(&shell, cx);
    click(cx, "flux-panel-btn");
    click(cx, "panel-vault");
    shell.update(cx, |shell, _| {
        assert!(shell.vault_open && !shell.memory_open)
    });
    sent(&shell, cx);
    click(cx, "bot-page-logins");
    let messages = sent(&shell, cx);
    let request = messages
        .iter()
        .find(|m| m["method"] == "bot.browser_access")
        .expect("pedido");
    assert_eq!(request["params"]["allow"], true);
}

#[gpui::test]
fn chat_link_opens_local_html_in_active_browser(cx: &mut gpui::TestAppContext) {
    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    let store = shell.update_in(cx, |shell, window, cx| {
        shell.store.update(cx, |store, _| {
            store.connected = true;
            store.official.push(OfficialPlugin {
                id: "browser".into(),
                installed: true,
                enabled: true,
                engine: "chrome".into(),
                engines: vec!["chrome".into()],
                enabled_engines: vec!["chrome".into()],
                ..OfficialPlugin::default()
            });
            store.take_sent_messages();
        });
        shell.open_chat_link("/tmp/Meu mockup #1.html", window, cx);
        shell.store.clone()
    });
    store.update(cx, |store, _| {
        let sent = store.take_sent_messages();
        let navigation = sent
            .iter()
            .find(|m| m["method"] == "browser.navigate")
            .unwrap();
        assert_eq!(
            navigation["params"]["url"],
            "file:///tmp/Meu%20mockup%20%231.html"
        );
        assert!(store.browser.temp_requested || store.browser.watching);
    });
}

#[gpui::test]
fn browser_report_completion_preserves_window(cx: &mut gpui::TestAppContext) {
    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    let store = shell.update(cx, |shell, _| shell.store.clone());
    store.update(cx, |s, cx| {
        let chat = s.chats.entry("report".into()).or_default();
        chat.apply(
            "turn_started",
            1,
            &serde_json::json!({"prompt":"@flux-browser chromium"}),
        );
        chat.apply("message", 1, &serde_json::json!({"text":"Relatório final"}));
        s.threads.push(flux_protocol::Thread {
            id: "report".into(),
            workspace_id: "test".into(),
            provider_id: "test".into(),
            title: "Relatório".into(),
            mode: "ask".into(),
            state: flux_protocol::AgentState::Working,
        });
        s.open_browser();
        cx.notify();
    });
    cx.run_until_parked();
    for (method, kind) in [
        ("acp.event", "turn_finished"),
        ("acp.event", "state"),
        ("browser.closed", ""),
    ] {
        store.update(cx, |s, cx| {
                s.on_message(serde_json::json!({"method":method,"params":{
                    "thread_id":"report","turn":1,"kind":kind,"data":{"state":"done","status":"completed"}
                }}));
                cx.notify();
            });
        cx.run_until_parked();
        store.update(cx, |s, _| assert!(!s.chats["report"].turns[0].running));
        let windows = cx.update(|_, app| app.windows().len());
        eprintln!("{method} {kind}: {windows} janela(s)");
        assert_eq!(windows, 1);
        assert!(cx.debug_bounds("browser-panel").is_some());
    }
}

#[gpui::test]
fn browser_panel_can_open_and_close_without_a_page(cx: &mut gpui::TestAppContext) {
    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    let store = shell.update(cx, |shell, _| shell.store.clone());
    for open in [true, false] {
        store.update(cx, |s, cx| {
            if open {
                s.open_browser();
            } else {
                s.close_browser();
            }
            cx.notify();
        });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("browser-panel").is_some(), open);
        assert_eq!(cx.debug_bounds("browser-close").is_some(), open);
    }
}

#[gpui::test]
fn github_error_is_visible_when_install_form_is_closed(cx: &mut gpui::TestAppContext) {
    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    shell.update(cx, |shell, cx| {
        shell.store.update(cx, |s, _| s.ui_privileged = false);
        shell.open_settings(cx);
        shell.set_settings_section(SettingsSection::Plugins, cx);
        shell.store.update(cx, |s, cx| {
            s.github_error = Some("falha de rede".into());
            cx.notify();
        });
    });
    cx.simulate_resize(gpui_kit::size(gpui_kit::px(1400.), gpui_kit::px(2000.)));
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(
        cx.debug_bounds("github-error").is_some(),
        "erro deve aparecer com formulário fechado"
    );
}

#[gpui::test]
fn notification_switches_are_on_by_default_and_listed_in_settings(cx: &mut gpui::TestAppContext) {
    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    shell.update(cx, |shell, cx| {
        assert_eq!(shell.prefs.notifications, None);
        assert_eq!(shell.prefs.notification_sound, None);
        shell.open_settings(cx);
        shell.set_settings_section(SettingsSection::General, cx);
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(cx.debug_bounds("settings-notify").is_some());
    assert!(cx.debug_bounds("settings-notify-sound").is_some());
}

#[gpui::test]
fn github_install_confirmation_offers_explicit_choice(cx: &mut gpui::TestAppContext) {
    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    let store = shell.update(cx, |shell, cx| {
        shell.store.update(cx, |s, _| s.ui_privileged = false);
        shell.open_settings(cx);
        shell.set_settings_section(SettingsSection::Plugins, cx);
        shell.store.clone()
    });
    store.update(cx, |s, cx| {
            s.github_installed = Some(serde_json::json!({"id":"temas","name":"Temas","url":"https://github.com/exemplo/temas.git"}));
            cx.notify();
        });
    cx.simulate_resize(gpui_kit::size(gpui_kit::px(1400.), gpui_kit::px(2000.)));
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(cx.debug_bounds("github-activate").is_some());
    let keep = cx
        .debug_bounds("github-leave-disabled")
        .expect("opção de manter desativado");
    cx.simulate_click(keep.center(), gpui_kit::Modifiers::default());
    assert!(store.read_with(cx, |s, _| s.github_installed.is_none()));
}

#[gpui::test]
fn reserve_selector_picks_provider_then_model(cx: &mut gpui::TestAppContext) {
    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    let store = shell.update(cx, |shell, cx| {
        shell.open_settings(cx);
        shell.set_settings_section(SettingsSection::Orchestration, cx);
        shell.store.clone()
    });
    store.update(cx, |s, cx| {
        s.connected = true;
        s.ui_privileged = true;
        s.providers = serde_json::from_value(serde_json::json!([{
            "id": "codex", "command": ["codex-acp"], "available": true,
            "config_options": [{"id": "model", "name": "Model", "category": "model",
                "current": "a", "options": [{"value": "smart", "name": "Smart"}]}]
        }]))
        .unwrap();
        s.take_sent_messages();
        cx.notify();
    });
    cx.simulate_resize(gpui_kit::size(gpui_kit::px(1400.), gpui_kit::px(3000.)));
    let click = |cx: &mut gpui::VisualTestContext, selector: &'static str| {
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        let bounds = cx.debug_bounds(selector).expect(selector);
        cx.simulate_click(bounds.center(), gpui_kit::Modifiers::default());
    };
    for (selector, model) in [
        ("reserve-provider-codex", None),
        ("reserve-model-smart", Some("smart")),
    ] {
        click(cx, selector);
        let id = store.update(cx, |s, cx| {
            let sent = s.take_sent_messages();
            let request = sent
                .iter()
                .find(|m| m["method"] == "acp.reserve_set")
                .expect("escolha enviada");
            assert_eq!(request["params"]["provider"], "codex");
            assert_eq!(request["params"]["model"].as_str(), model);
            let id = request["id"].clone();
            s.on_message(serde_json::json!({"id": id, "result":
                    {"provider": "codex", "model": model, "source": "app"}}));
            cx.notify();
            id
        });
        assert!(id.is_u64());
    }
    assert!(store.read_with(cx, |s, _| s.reserve.model.as_deref() == Some("smart")));

    // Sem o canal privado as pílulas não enviam nada.
    store.update(cx, |s, cx| {
        s.ui_privileged = false;
        cx.notify();
    });
    click(cx, "reserve-provider-none");
    assert!(store.update(cx, |s, _| s.take_sent_messages().is_empty()));
}

#[gpui::test]
fn official_browser_card_offers_download_until_installed(cx: &mut gpui::TestAppContext) {
    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    let store = shell.update(cx, |shell, cx| {
        shell.open_settings(cx);
        shell.set_settings_section(SettingsSection::Plugins, cx);
        shell.store.clone()
    });
    let mut plugin = OfficialPlugin {
        id: "browser".into(),
        name: "Navegador".into(),
        supported: true,
        ..OfficialPlugin::default()
    };
    for installed in [false, true] {
        plugin.installed = installed;
        if installed {
            plugin.engine = "chrome".into();
            plugin.engines = vec!["chrome".into(), "obscura".into()];
            plugin.enabled_engines = plugin.engines.clone();
            plugin.enabled = true;
        }
        store.update(cx, |s, cx| {
            s.official = vec![plugin.clone()];
            cx.notify();
        });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("off-install").is_some(), !installed);
        assert_eq!(cx.debug_bounds("off-remove").is_some(), installed);
    }
}

#[gpui::test]
fn tabbar_exposes_drag_region_and_min_gap_with_many_tabs(cx: &mut gpui::TestAppContext) {
    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    let store = shell.update(cx, |shell, _| shell.store.clone());
    store.update(cx, |s, cx| {
        for i in 0..12 {
            s.threads.push(flux_protocol::Thread {
                id: format!("drag-t-{i}"),
                workspace_id: "test".into(),
                provider_id: "test".into(),
                title: format!("Conversa longa {i} para lotar a barra"),
                mode: "ask".into(),
                state: flux_protocol::AgentState::Idle,
            });
        }
        cx.notify();
    });
    cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(600.)));
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    let root = cx.debug_bounds("tabbar-root");
    let gap = cx.debug_bounds("tabbar-drag-gap");
    let plus = cx.debug_bounds("new-tab");
    eprintln!("tabbar_root={root:?} tabbar_drag_gap={gap:?} new_tab={plus:?}");
    assert!(
        root.is_some(),
        "barra padrão precisa expor tabbar-root para arraste em todo espaço vazio"
    );
    let gap = gap.expect("faixa mínima tabbar-drag-gap precisa existir mesmo com 12 abas");
    assert!(
        gap.size.width >= gpui::px(32.),
        "faixa mínima de arraste muito estreita: {:?}",
        gap.size.width
    );

    // Clique simples no vazio da barra arma no mouse_down e desarma no mouse_up
    // (inclusive quando a soltura ocorre fora da faixa de 48px) sem acionar
    // start_window_move() (que daria panic no TestWindow).
    cx.simulate_mouse_down(
        gap.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    let armed_on_gap = shell.read_with(cx, |s, _| s.tabbar_move_armed);
    eprintln!("tabbar_move_armed após mouse_down em gap: {armed_on_gap}");
    assert!(
        armed_on_gap,
        "mouse_down em espaço vazio deve armar o arraste da janela"
    );
    cx.simulate_mouse_up(
        gpui::point(gap.center().x, gpui::px(220.)),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    let armed_after_up_outside = shell.read_with(cx, |s, _| s.tabbar_move_armed);
    eprintln!("tabbar_move_armed após mouse_up fora da barra: {armed_after_up_outside}");
    assert!(
        !armed_after_up_outside,
        "mouse_up fora da faixa de 48px deve desarmar o arraste sem mover a janela"
    );

    // Clique em controles da barra NÃO deve armar arraste da janela.
    for control in ["new-tab", "drag-tabbar-region"] {
        let bounds = cx.debug_bounds(control).expect(control);
        cx.simulate_mouse_down(
            bounds.center(),
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        let armed = shell.read_with(cx, |s, _| s.tabbar_move_armed);
        eprintln!("tabbar_move_armed em {control}: {armed}");
        assert!(
            !armed,
            "controle {control} não pode armar movimento da janela"
        );
        cx.simulate_mouse_up(
            bounds.center(),
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
    }

    // Mesmo em janela estreita (640px) com 12 abas, a faixa fora do overflow_hidden permanece 32px.
    cx.simulate_resize(gpui::size(gpui::px(640.), gpui::px(480.)));
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    let narrow_gap = cx
        .debug_bounds("tabbar-drag-gap")
        .expect("tabbar-drag-gap em janela estreita");
    eprintln!("tabbar_drag_gap em 640px: {narrow_gap:?}");
    assert!(
        narrow_gap.size.width >= gpui::px(32.),
        "tabbar-drag-gap foi cortada em janela estreita: {:?}",
        narrow_gap.size.width
    );
}

#[test]
fn usage_em_uso_matches_exact_provider_id_only() {
    use super::is_active_usage_provider;
    assert!(is_active_usage_provider("codex-work", Some("codex-work")));
    assert!(!is_active_usage_provider("codex", Some("codex-work")));
    assert!(!is_active_usage_provider("codex-work", Some("codex")));
    assert!(!is_active_usage_provider("codex", None));
    assert!(!is_active_usage_provider("antigravity-extra", None));
}

#[test]
fn usage_context_only_still_reports_unavailable_quota() {
    use super::has_quota_windows;
    let context_only = vec![flux_protocol::UsageWindow {
        label: "Contexto ativo".into(),
        used_percent: Some(30.0),
        detail: "30k/100k".into(),
    }];
    assert!(!has_quota_windows(&[]));
    assert!(!has_quota_windows(&context_only));

    let with_quota = vec![
        flux_protocol::UsageWindow {
            label: "Janela 5h".into(),
            used_percent: Some(25.0),
            detail: "75% restante".into(),
        },
        context_only[0].clone(),
    ];
    assert!(has_quota_windows(&with_quota));
}

#[gpui::test]
fn editor_preserves_drafts_handles_conflict_and_guards_window_close(cx: &mut gpui::TestAppContext) {
    use crate::state::{DraftStatus, FileConflict};
    use flux_protocol::{FileContent, FileWriteResult, Project, Workspace};

    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    let store = shell.update(cx, |shell, cx| {
        shell.right_panel_modes.insert("p1".into(), "files".into());
        shell.open_review(cx);
        shell.review_animate = false;
        shell.store.clone()
    });

    // Estado limpo permite fechar a janela sem modal.
    let clean_close = cx.update(|window, app| {
        shell.update(app, |shell, cx| shell.on_window_should_close(window, cx))
    });
    assert!(clean_close);

    // Cadastra dois workspaces e abre um arquivo editável no primeiro.
    store.update(cx, |s, cx| {
        s.projects = vec![
            Project {
                id: "p1".into(),
                name: "proj-1".into(),
                root_path: "/tmp/p1".into(),
            },
            Project {
                id: "p2".into(),
                name: "proj-2".into(),
                root_path: "/tmp/p2".into(),
            },
        ];
        s.workspaces = vec![
            Workspace {
                id: "ws1".into(),
                project_id: "p1".into(),
                name: "main".into(),
                branch: Some("main".into()),
                path: "/tmp/p1".into(),
                is_worktree: false,
            },
            Workspace {
                id: "ws2".into(),
                project_id: "p2".into(),
                name: "main".into(),
                branch: Some("main".into()),
                path: "/tmp/p2".into(),
                is_worktree: false,
            },
        ];
        s.workspace = Some("ws1".into());
        s.ws_files = std::sync::Arc::new(vec!["src/main.rs".into()]);
        s.selected_files.insert("ws1".into(), "src/main.rs".into());
        s.ws_file_ws = Some("ws1".into());
        s.ws_file = Some(std::sync::Arc::new(FileContent {
            path: "src/main.rs".into(),
            content: "fn main() {}\n".into(),
            truncated: false,
            binary: false,
            utf8_valid: true,
            version: Some("v1".into()),
            readonly_reason: None,
        }));
        s.update_draft(
            "ws1",
            "src/main.rs",
            "fn main() { println!(\"oi\"); }\n".into(),
        );
        cx.notify();
    });
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(cx.debug_bounds("editor-banner-unsaved").is_some());
    assert!(cx.debug_bounds("rev-file-editor-wrap").is_some());

    // Fechar e reabrir painel direito preserva o rascunho.
    shell.update(cx, |shell, cx| {
        shell.review_open = false;
        shell.review_closing = false;
        shell.review_animate = false;
        cx.notify();
    });
    assert!(store.read_with(cx, |s, _| s.has_unsaved_drafts()));
    shell.update(cx, |shell, cx| {
        shell.open_review(cx);
        shell.review_animate = false;
        cx.notify();
    });
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(cx.debug_bounds("editor-banner-unsaved").is_some());

    // Alternar projeto e fechar/reabrir painel preserva o rascunho.
    store.update(cx, |s, cx| {
        s.select_workspace(Some("ws2".into()), cx);
    });
    assert!(store.read_with(cx, |s, _| s.has_unsaved_drafts()));
    store.update(cx, |s, cx| {
        s.select_workspace(Some("ws1".into()), cx);
    });
    assert_eq!(
        store.read_with(cx, |s, _| s
            .draft_for("ws1", "src/main.rs")
            .map(|d| d.content.clone())),
        Some("fn main() { println!(\"oi\"); }\n".into())
    );

    // Conflito externo preserva o rascunho e exibe banner com Recarregar e Salvar como novo arquivo.
    store.update(cx, |s, cx| {
        if let Some(d) = s.file_drafts.get_mut(&("ws1".into(), "src/main.rs".into())) {
            d.status = DraftStatus::Conflict;
            d.conflict = Some(FileConflict {
                reason: "O arquivo mudou no disco.".into(),
                actual_version: Some("v2".into()),
                disk_content: Some("fn main() { /* externo */ }\n".into()),
                disk_truncated: false,
                disk_binary: false,
                disk_utf8_valid: true,
            });
            d.show_diff = true;
        }
        cx.notify();
    });
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(cx.debug_bounds("editor-banner-conflict").is_some());
    assert!(cx.debug_bounds("editor-reload-btn").is_some());
    assert!(cx.debug_bounds("editor-save-as-btn").is_some());
    assert!(cx.debug_bounds("editor-conflict-diff").is_some());

    // Clicar em "Salvar como novo arquivo" abre formulário inline e preserva rascunho.
    let save_as_btn = cx.debug_bounds("editor-save-as-btn").unwrap();
    cx.simulate_click(save_as_btn.center(), gpui::Modifiers::default());
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(cx.debug_bounds("editor-save-as-bar").is_some());
    assert_eq!(
        store.read_with(cx, |s, _| s
            .draft_for("ws1", "src/main.rs")
            .map(|d| d.content.clone())),
        Some("fn main() { println!(\"oi\"); }\n".into())
    );

    // Fechar janela com conflito abre o modal com Cancelar, Descartar e Salvar.
    let dirty_close = cx.update(|window, app| {
        shell.update(app, |shell, cx| shell.on_window_should_close(window, cx))
    });
    assert!(!dirty_close);
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(cx.debug_bounds("close-unsaved-cancel").is_some());
    assert!(cx.debug_bounds("close-unsaved-discard").is_some());
    assert!(cx.debug_bounds("close-unsaved-save").is_some());

    // Cancelar mantém janela aberta e preserva o rascunho.
    let cancel = cx.debug_bounds("close-unsaved-cancel").unwrap();
    cx.simulate_click(cancel.center(), gpui::Modifiers::default());
    assert!(store.read_with(cx, |s, _| s.has_unsaved_drafts()));
    assert!(!shell.read_with(cx, |s, _| s.close_modal_open));

    // Salvar durante conflito não fecha nem sobrescreve.
    let can_close = store.update(cx, |s, _| s.begin_close_save());
    assert!(!can_close);
    assert!(store.read_with(cx, |s, _| s.close_focus_target.is_some()));
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(store.read_with(cx, |s, _| s.close_focus_target.is_none()));
    assert!(shell.read_with(cx, |s, _| s.review_open));

    // Salvar com edição concorrente em voo preserva o texto mais recente como não salvo.
    store.update(cx, |s, _| {
        s.connected = true;
        s.ui_privileged = true;
        s.discard_draft("ws1", "src/main.rs");
        s.ws_file_ws = Some("ws1".into());
        s.ws_file = Some(std::sync::Arc::new(FileContent {
            path: "src/main.rs".into(),
            content: "base\n".into(),
            truncated: false,
            binary: false,
            utf8_valid: true,
            version: Some("v1".into()),
            readonly_reason: None,
        }));
        s.update_draft("ws1", "src/main.rs", "primeira\n".into());
        let save_id = s.save_draft("ws1", "src/main.rs").unwrap();
        s.update_draft("ws1", "src/main.rs", "segunda\n".into());
        s.apply_file_write_result(
            "ws1".into(),
            "src/main.rs".into(),
            "src/main.rs".into(),
            save_id,
            false,
            FileWriteResult::Saved {
                path: "src/main.rs".into(),
                version: "v2".into(),
            },
        );
        let d = s.draft_for("ws1", "src/main.rs").unwrap();
        assert_eq!(d.base_version, "v2");
        assert_eq!(d.content, "segunda\n");
        assert_eq!(d.status, DraftStatus::Unsaved);
    });

    // Arquivos truncados (>512 KiB), binários, UTF-8 inválidos ou somente leitura não abrem o editor editável.
    for (path, fc, expect_readonly) in [
        (
            "big.txt",
            FileContent {
                path: "big.txt".into(),
                content: "linha\n".into(),
                truncated: true,
                binary: false,
                utf8_valid: true,
                version: None,
                readonly_reason: None,
            },
            true,
        ),
        (
            "bin.dat",
            FileContent {
                path: "bin.dat".into(),
                content: String::new(),
                truncated: false,
                binary: true,
                utf8_valid: true,
                version: None,
                readonly_reason: None,
            },
            false,
        ),
        (
            "latin.txt",
            FileContent {
                path: "latin.txt".into(),
                content: "".into(),
                truncated: false,
                binary: false,
                utf8_valid: false,
                version: None,
                readonly_reason: None,
            },
            true,
        ),
        (
            "ro.txt",
            FileContent {
                path: "ro.txt".into(),
                content: "fixo\n".into(),
                truncated: false,
                binary: false,
                utf8_valid: true,
                version: None,
                readonly_reason: Some("Arquivo somente leitura.".into()),
            },
            true,
        ),
    ] {
        store.update(cx, |s, cx| {
            s.discard_draft("ws1", "src/main.rs");
            s.selected_files.insert("ws1".into(), path.into());
            s.ws_file_ws = Some("ws1".into());
            s.ws_file = Some(std::sync::Arc::new(fc));
            cx.notify();
        });
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(
            cx.debug_bounds("rev-file-editor-wrap").is_none(),
            "{path} não deve abrir editor editável"
        );
        assert_eq!(
            cx.debug_bounds("rev-file-readonly").is_some(),
            expect_readonly,
            "{path} readonly inesperado"
        );
    }

    // Voltar a arquivo editável + validar Ctrl+S fora do foco e Esc durante close_pending.
    store.update(cx, |s, cx| {
        s.selected_files.insert("ws1".into(), "src/main.rs".into());
        s.ws_file_ws = Some("ws1".into());
        s.ws_file = Some(std::sync::Arc::new(FileContent {
            path: "src/main.rs".into(),
            content: "base\n".into(),
            truncated: false,
            binary: false,
            utf8_valid: true,
            version: Some("v1".into()),
            readonly_reason: None,
        }));
        s.update_draft("ws1", "src/main.rs", "descartar\n".into());
        cx.notify();
    });
    // Ctrl+Shift+S ou Ctrl+S sem foco no editor não dispara save.
    let win = cx.windows()[0];
    cx.dispatch_keystroke(win, gpui::Keystroke::parse("ctrl-shift-s").unwrap());
    cx.dispatch_keystroke(win, gpui::Keystroke::parse("ctrl-s").unwrap());
    assert!(!store.read_with(cx, |s, _| s.draft_for("ws1", "src/main.rs").unwrap().saving));

    let blocked = cx.update(|window, app| {
        shell.update(app, |shell, cx| shell.on_window_should_close(window, cx))
    });
    assert!(!blocked);
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    // Durante close_pending, Esc NÃO pode fechar o modal.
    store.update(cx, |s, _| s.close_pending = true);
    cx.dispatch_keystroke(win, gpui::Keystroke::parse("escape").unwrap());
    assert!(shell.read_with(cx, |s, _| s.close_modal_open));
    store.update(cx, |s, _| s.close_pending = false);

    let discard = cx.debug_bounds("close-unsaved-discard").unwrap();
    cx.simulate_click(discard.center(), gpui::Modifiers::default());
    assert!(!store.read_with(cx, |s, _| s.has_unsaved_drafts()));
    assert!(shell.read_with(cx, |s, _| s.allow_window_close));
}

#[gpui::test]
fn editor_focus_blocks_pty_modal_captures_keys_and_orphaned_drafts_recover(
    cx: &mut gpui::TestAppContext,
) {
    use flux_protocol::{FileContent, Project, Workspace};

    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    let store = shell.update(cx, |shell, cx| {
        shell.right_panel_modes.insert("p1".into(), "files".into());
        shell.open_review(cx);
        shell.review_animate = false;
        shell.store.clone()
    });
    let win = cx.windows()[0];

    store.update(cx, |s, cx| {
        s.connected = true;
        s.ui_privileged = true;
        s.projects = vec![Project {
            id: "p1".into(),
            name: "p1".into(),
            root_path: "/tmp/p1".into(),
        }];
        s.workspaces = vec![Workspace {
            id: "ws1".into(),
            project_id: "p1".into(),
            name: "main".into(),
            branch: Some("main".into()),
            path: "/tmp/p1".into(),
            is_worktree: false,
        }];
        s.workspace = Some("ws1".into());
        s.focused = Some("term-1".into());
        s.screens
            .insert("term-1".into(), crate::state::Screen::default());
        s.selected_files.insert("ws1".into(), "src/main.rs".into());
        s.ws_file_ws = Some("ws1".into());
        s.ws_file = Some(std::sync::Arc::new(FileContent {
            path: "src/main.rs".into(),
            content: "fn main() {}\n".into(),
            truncated: false,
            binary: false,
            utf8_valid: true,
            version: Some("v1".into()),
            readonly_reason: None,
        }));
        s.update_draft("ws1", "src/main.rs", "rascunho\n".into());
        cx.notify();
    });
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }

    // 1) Foco nos 3 campos (editor, save_as, busca) NÃO encaminha para PTY nem responde `pending_questions`.
    store.update(cx, |s, _| {
        s.pending_questions.insert(
            "term-1".into(),
            flux_protocol::QuestionRequest {
                request_id: "q1".into(),
                thread_id: "term-1".into(),
                questions: vec![flux_protocol::QuestionSpec {
                    question: "Prosseguir?".into(),
                    options: vec!["Sim".into(), "Não".into()],
                    multi_select: false,
                }],
            },
        );
        let _ = s.take_sent_messages();
    });
    for _ in 0..2 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    for field in 0..3 {
        cx.update(|window, app| {
            use gpui_kit::Focusable;
            shell.update(app, |shell, cx| {
                let fh = match field {
                    0 => shell.file_editor.read(cx).focus_handle(cx),
                    1 => {
                        shell.open_save_as("ws1", "src/main.rs", window, cx);
                        shell.save_as_input.read(cx).focus_handle(cx)
                    }
                    _ => shell.file_search.read(cx).focus_handle(cx),
                };
                window.focus(&fh, cx);
                assert!(shell.editor_input_focused(window, cx));
            });
        });
        for k in ["1", "down", "up", "enter", "a"] {
            cx.dispatch_keystroke(win, gpui::Keystroke::parse(k).unwrap());
        }
        let sent = store.read_with(cx, |s, _| s.take_sent_messages());
        assert!(
            !sent.iter().any(|m| m["method"] == "terminal.input"),
            "campo {field} vazou terminal.input: {sent:?}"
        );
        assert!(
            !sent.iter().any(|m| m["method"] == "acp.answer_question"),
            "campo {field} vazou acp.answer_question: {sent:?}"
        );
        assert!(store.read_with(cx, |s, _| s.pending_questions.contains_key("term-1")));
        if field == 1 {
            // Fecha save_as para o próximo campo.
            cx.dispatch_keystroke(win, gpui::Keystroke::parse("escape").unwrap());
            assert!(store.read_with(cx, |s, _| s.pending_questions.contains_key("term-1")));
        }
    }

    // Controle positivo: com o terminal focado (`shell.focus`), tecla `a` emite `terminal.input`.
    cx.update(|window, app| {
        shell.update(app, |shell, cx| {
            shell.focus.focus(window, cx);
        });
    });
    let _ = store.read_with(cx, |s, _| s.take_sent_messages());
    cx.dispatch_keystroke(win, gpui::Keystroke::parse("a").unwrap());
    let pty_sent = store.read_with(cx, |s, _| s.take_sent_messages());
    assert!(
        pty_sent.iter().any(|m| m["method"] == "terminal.input"),
        "controle positivo falhou: terminal focado não emitiu terminal.input: {pty_sent:?}"
    );

    // 2) Esc prioriza modal superior (`palette_open`) ANTES de `save_as`.
    cx.update(|window, app| {
        shell.update(app, |shell, cx| {
            shell.open_save_as("ws1", "src/main.rs", window, cx);
            shell.palette_open = true;
            shell.palette_closing = false;
        });
    });
    cx.dispatch_keystroke(win, gpui::Keystroke::parse("escape").unwrap());
    assert!(shell.read_with(cx, |s, _| s.palette_closing || !s.palette_open));
    assert!(shell.read_with(cx, |s, _| s.save_as_target.is_some()));

    // Esc em save_as enquanto `saving == true` não fecha o formulário.
    shell.update(cx, |shell, cx| {
        shell.palette_open = false;
        shell.palette_closing = false;
        shell.store.update(cx, |s, _| {
            if let Some(d) = s.file_drafts.get_mut(&("ws1".into(), "src/main.rs".into())) {
                d.saving = true;
            }
        });
    });
    cx.dispatch_keystroke(win, gpui::Keystroke::parse("escape").unwrap());
    assert!(shell.read_with(cx, |s, _| s.save_as_target.is_some()));
    store.update(cx, |s, _| {
        if let Some(d) = s.file_drafts.get_mut(&("ws1".into(), "src/main.rs".into())) {
            d.saving = false;
        }
    });

    // 3) Abrir modal captura foco e bloqueia mutação do editor por keybindings (mesmo com editor antes focado).
    let before_editor = shell.read_with(cx, |s, cx| s.file_editor.read(cx).value().to_string());
    cx.update(|window, app| {
        shell.update(app, |shell, cx| {
            let blocked = shell.on_window_should_close(window, cx);
            assert!(!blocked);
            assert!(shell.close_modal_focus.is_focused(window));
        });
    });
    cx.dispatch_keystroke(win, gpui::Keystroke::parse("x").unwrap());
    cx.dispatch_keystroke(win, gpui::Keystroke::parse("backspace").unwrap());
    cx.dispatch_keystroke(win, gpui::Keystroke::parse("ctrl-s").unwrap());
    let after_editor = shell.read_with(cx, |s, cx| s.file_editor.read(cx).value().to_string());
    assert_eq!(before_editor, after_editor);
    assert!(shell.read_with(cx, |s, _| s.close_modal_open));
    assert!(!store.read_with(cx, |s, _| s.draft_for("ws1", "src/main.rs").unwrap().saving));

    // Fecha modal para testar descarte offline + recuperação de rascunho órfão.
    cx.dispatch_keystroke(win, gpui::Keystroke::parse("escape").unwrap());
    assert!(!shell.read_with(cx, |s, _| s.close_modal_open));

    // 4) Descartar offline restaura `base_content` no `ws_file`.
    store.update(cx, |s, _| {
        s.connected = false;
        s.ws_file = None;
        s.discard_draft("ws1", "src/main.rs");
        assert_eq!(
            s.ws_file.as_ref().map(|f| f.content.as_str()),
            Some("fn main() {}\n")
        );
        // Recria rascunho para testar recuperação órfã.
        s.connected = true;
        s.update_draft("ws1", "src/main.rs", "orfao\n".into());
    });

    // 5) Remoção externa do workspace preserva rascunho órfão, bloqueia `begin_close_save` e não seleciona workspace fantasma.
    store.update(cx, |s, cx| {
        s.workspaces.clear();
        let _ = s.take_sent_messages();
        assert!(!s.begin_close_save());
        assert!(s.open_orphan_recovery);
        assert!(s.close_focus_target.is_none());
        let sent = s.take_sent_messages();
        assert!(
            !sent.iter().any(|m| m["method"] == "workspace.file_write"),
            "não deve enviar escrita para workspace órfão: {sent:?}"
        );
        cx.notify();
    });
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert_eq!(store.read_with(cx, |s, _| s.orphaned_drafts().len()), 1);
    assert!(cx.debug_bounds("editor-orphaned-drafts").is_some());
    assert!(cx.debug_bounds("orphan-copy-0").is_some());
    assert!(cx.debug_bounds("orphan-export-0").is_some());
    assert!(cx.debug_bounds("orphan-discard-0").is_some());
}

#[gpui::test]
fn right_panel_picker_and_per_project_persistence(cx: &mut gpui::TestAppContext) {
    use flux_protocol::{Project, Workspace};

    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    let store = shell.update(cx, |shell, cx| {
        shell.right_panel_modes.clear();
        shell.open_review(cx);
        shell.review_animate = false;
        shell.store.clone()
    });
    store.update(cx, |s, cx| {
        s.projects = vec![
            Project {
                id: "p1".into(),
                name: "proj-1".into(),
                root_path: "/tmp/p1".into(),
            },
            Project {
                id: "p2".into(),
                name: "proj-2".into(),
                root_path: "/tmp/p2".into(),
            },
        ];
        s.workspaces = vec![
            Workspace {
                id: "ws1".into(),
                project_id: "p1".into(),
                name: "main".into(),
                branch: Some("main".into()),
                path: "/tmp/p1".into(),
                is_worktree: false,
            },
            Workspace {
                id: "ws2".into(),
                project_id: "p2".into(),
                name: "main".into(),
                branch: Some("main".into()),
                path: "/tmp/p2".into(),
                is_worktree: false,
            },
        ];
        s.workspace = Some("ws1".into());
        cx.notify();
    });
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    // Primeira abertura do projeto p1 mostra a escolha inicial.
    assert!(cx.debug_bounds("rp-picker").is_some());
    assert!(cx.debug_bounds("rp-pick-files").is_some());
    assert!(cx.debug_bounds("rp-pick-browser").is_some());
    assert!(cx.debug_bounds("rp-pick-terminal").is_some());

    // Escolher Arquivos persiste para p1.
    let pick_files = cx.debug_bounds("rp-pick-files").unwrap();
    cx.simulate_click(pick_files.center(), gpui::Modifiers::default());
    for _ in 0..2 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert_eq!(
        shell.read_with(cx, |s, _| s.right_panel_modes.get("p1").cloned()),
        Some("files".into())
    );
    assert!(cx.debug_bounds("rp-picker").is_none());

    // Projeto p2 ainda não escolheu -> mostra picker.
    store.update(cx, |s, cx| s.select_workspace(Some("ws2".into()), cx));
    for _ in 0..2 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    // O painel aberto em p1 não vem junto; em p2 ele começa fechado.
    assert!(!shell.read_with(cx, |s, _| s.review_open));
    shell.update(cx, |shell, cx| {
        shell.open_review(cx);
        shell.review_animate = false;
    });
    for _ in 0..2 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(cx.debug_bounds("rp-picker").is_some());

    // Escolher Terminal para p2.
    let pick_term = cx.debug_bounds("rp-pick-terminal").unwrap();
    cx.simulate_click(pick_term.center(), gpui::Modifiers::default());
    for _ in 0..2 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert_eq!(
        shell.read_with(cx, |s, _| s.right_panel_modes.get("p2").cloned()),
        Some("terminal".into())
    );

    // Voltar para p1 restaura Arquivos; fechar e reabrir mantém Arquivos.
    store.update(cx, |s, cx| s.select_workspace(Some("ws1".into()), cx));
    for _ in 0..2 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert_eq!(
        shell.read_with(cx, |s, cx| s.current_right_panel_mode(cx)),
        super::RightPanelMode::Files
    );
    shell.update(cx, |shell, cx| {
        shell.review_open = false;
        shell.review_closing = false;
        shell.open_review(cx);
        shell.review_animate = false;
    });
    assert_eq!(
        shell.read_with(cx, |s, cx| s.current_right_panel_mode(cx)),
        super::RightPanelMode::Files
    );

    // Reabrir picker pelo ícone grid não apaga a preferência salva de p1.
    let grid = cx.debug_bounds("rp-mode-picker").unwrap();
    cx.simulate_click(grid.center(), gpui::Modifiers::default());
    for _ in 0..2 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(cx.debug_bounds("rp-picker").is_some());
    assert_eq!(
        shell.read_with(cx, |s, _| s.right_panel_modes.get("p1").cloned()),
        Some("files".into())
    );
}

#[gpui::test]
fn sidebar_trash_asks_before_removing_project(cx: &mut gpui::TestAppContext) {
    use flux_protocol::{Project, Workspace};

    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    let store = shell.read_with(cx, |shell, _| shell.store.clone());
    store.update(cx, |s, cx| {
        s.connected = true;
        s.projects = vec![Project {
            id: "p1".into(),
            name: "p1".into(),
            root_path: "/tmp/p1".into(),
        }];
        s.workspaces = vec![Workspace {
            id: "ws1".into(),
            project_id: "p1".into(),
            name: "main".into(),
            branch: Some("main".into()),
            path: "/tmp/p1".into(),
            is_worktree: false,
        }];
        let _ = s.take_sent_messages();
        cx.notify();
    });
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));
    cx.run_until_parked();

    let trash = cx
        .debug_bounds("rm-project-p1")
        .expect("lixeira na linha do projeto");
    cx.simulate_mouse_move(trash.center(), None, gpui::Modifiers::default());
    cx.simulate_click(trash.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    let sent = store.read_with(cx, |s, _| s.take_sent_messages());
    assert!(
        !sent.iter().any(|m| m["method"] == "project.remove"),
        "{sent:?}"
    );

    let ok = cx.debug_bounds("confirm-ok").expect("modal de confirmação");
    cx.simulate_click(ok.center(), gpui::Modifiers::default());
    let sent = store.read_with(cx, |s, _| s.take_sent_messages());
    let remove = sent
        .iter()
        .find(|m| m["method"] == "project.remove")
        .expect("deveria pedir a remoção ao daemon");
    assert_eq!(remove["params"]["project_id"], "p1");
    assert_eq!(remove["params"]["force"], true);
    assert_eq!(remove["params"]["delete_credentials"], false);
}

#[gpui::test]
fn dragging_on_terminal_selects_and_copies(cx: &mut gpui::TestAppContext) {
    use crate::state::Store;
    use gpui::{
        AppContext as _, Context, IntoElement, Modifiers, MouseButton, ParentElement as _,
        Styled as _, point, px,
    };

    struct Only(gpui::Entity<Store>);
    impl gpui::Render for Only {
        fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
            gpui::div()
                .size_full()
                .child(crate::blocks::terminal::terminal(
                    self.0.clone(),
                    "t1".into(),
                    crate::theme::DARK,
                    true,
                ))
        }
    }

    cx.update(gpui_kit::init);
    let store = cx.new(Store::new);
    store.update(cx, |s, _| {
        s.connected = true;
        s.screens.insert("t1".into(), Default::default());
    });
    let inner = store.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Only(inner));
    cx.run_until_parked();
    store.read_with(cx, |s, _| s.take_sent_messages());

    let none = Modifiers::default();
    cx.simulate_mouse_down(point(px(1.), px(1.)), MouseButton::Left, none);
    cx.simulate_mouse_move(point(px(60.), px(30.)), MouseButton::Left, none);
    cx.simulate_mouse_up(point(px(60.), px(30.)), MouseButton::Left, none);

    let sent = store.read_with(cx, |s, _| s.take_sent_messages());
    let methods: Vec<_> = sent.iter().map(|m| m["method"].as_str().unwrap()).collect();
    assert_eq!(
        methods,
        ["terminal.select", "terminal.select", "terminal.selection"]
    );
    assert_eq!(sent[0]["params"]["clicks"], 1);
    assert_eq!(sent[1]["params"]["row"], 1);
    assert!(sent[1]["params"]["clicks"].is_null());
}

#[gpui::test]
fn changes_card_starts_minimized_and_remembers_the_choice(cx: &mut gpui::TestAppContext) {
    let path = std::env::temp_dir().join(format!("flux-card-{}.json", std::process::id()));
    cx.update(gpui_kit::init);
    crate::prefs::with_test_path(path.clone(), || {
        let (shell, cx) = cx.add_window_view(Shell::new);
        assert!(!shell.read_with(cx, |s, _| s.prefs.diff_card_open));

        shell.update(cx, |s, cx| s.toggle_diff_card_minimized(cx));
        assert!(crate::prefs::UiPrefs::load().diff_card_open);

        let (reopened, cx) = cx.add_window_view(Shell::new);
        assert!(reopened.read_with(cx, |s, _| s.prefs.diff_card_open));
    });
    let _ = std::fs::remove_file(path);
}

#[gpui::test]
fn right_panel_browser_unavailable_shows_settings_action_without_assuming_install(
    cx: &mut gpui::TestAppContext,
) {
    use flux_protocol::{Project, Workspace};

    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    let store = shell.update(cx, |shell, cx| {
        shell
            .right_panel_modes
            .insert("p1".into(), "browser".into());
        shell.open_review(cx);
        shell.review_animate = false;
        shell.store.clone()
    });
    store.update(cx, |s, cx| {
        s.connected = true;
        s.projects = vec![Project {
            id: "p1".into(),
            name: "p1".into(),
            root_path: "/tmp/p1".into(),
        }];
        s.workspaces = vec![Workspace {
            id: "ws1".into(),
            project_id: "p1".into(),
            name: "main".into(),
            branch: Some("main".into()),
            path: "/tmp/p1".into(),
            is_worktree: false,
        }];
        s.workspace = Some("ws1".into());
        s.official = vec![OfficialPlugin {
            id: "browser".into(),
            name: "Navegador".into(),
            installed: true,
            engines: vec!["chrome".into()],
            enabled_engines: vec![],
            ..OfficialPlugin::default()
        }];
        let _ = s.take_sent_messages();
        cx.notify();
    });
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    let sent = store.read_with(cx, |s, _| s.take_sent_messages());
    assert!(
        !sent
            .iter()
            .any(|m| m["method"] == "browser.watch" || m["method"] == "official.install"),
        "não deve assumir instalação nem chamar browser.watch/official.install: {sent:?}"
    );
    assert!(cx.debug_bounds("browser-panel").is_some());
    assert!(cx.debug_bounds("br-open-settings").is_some());
    assert!(cx.debug_bounds("br-retry-official").is_some());

    // Verificar novamente dispara apenas official.list.
    let retry = cx.debug_bounds("br-retry-official").unwrap();
    cx.simulate_click(retry.center(), gpui::Modifiers::default());
    let retry_sent = store.read_with(cx, |s, _| s.take_sent_messages());
    assert!(retry_sent.iter().any(|m| m["method"] == "official.list"));

    // Abrir Configurações vai direto para a seção Plugins.
    let open_cfg = cx.debug_bounds("br-open-settings").unwrap();
    cx.simulate_click(open_cfg.center(), gpui::Modifiers::default());
    assert!(shell.read_with(cx, |s, _| s.settings_open));
    assert!(shell.read_with(cx, |s, _| s.settings_section == SettingsSection::Plugins));
}

#[gpui::test]
fn right_panel_switch_close_reconnect_preserve_drafts_browser_and_pty(
    cx: &mut gpui::TestAppContext,
) {
    use flux_protocol::{FileContent, PluginBlockInstance, Project, TerminalInfo, Workspace};

    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    let store = shell.update(cx, |shell, cx| {
        shell.right_panel_modes.insert("p1".into(), "files".into());
        shell.open_review(cx);
        shell.review_animate = false;
        shell.store.clone()
    });
    let win = cx.windows()[0];

    store.update(cx, |s, cx| {
        s.connected = true;
        s.ui_privileged = true;
        s.terminals_loaded = true;
        s.projects = vec![
            Project {
                id: "p1".into(),
                name: "p1".into(),
                root_path: "/tmp/p1".into(),
            },
            Project {
                id: "p2".into(),
                name: "p2".into(),
                root_path: "/tmp/p2".into(),
            },
        ];
        s.workspaces = vec![
            Workspace {
                id: "ws1".into(),
                project_id: "p1".into(),
                name: "main".into(),
                branch: Some("main".into()),
                path: "/tmp/p1".into(),
                is_worktree: false,
            },
            Workspace {
                id: "ws2".into(),
                project_id: "p2".into(),
                name: "main".into(),
                branch: Some("main".into()),
                path: "/tmp/p2".into(),
                is_worktree: false,
            },
        ];
        s.workspace = Some("ws1".into());
        s.official = vec![OfficialPlugin {
            id: "browser".into(),
            name: "Navegador".into(),
            installed: true,
            enabled: true,
            engine: "chrome".into(),
            engines: vec!["chrome".into()],
            enabled_engines: vec!["chrome".into()],
            ..OfficialPlugin::default()
        }];
        s.selected_files.insert("ws1".into(), "src/main.rs".into());
        s.ws_file_ws = Some("ws1".into());
        s.ws_file = Some(std::sync::Arc::new(FileContent {
            path: "src/main.rs".into(),
            content: "fn main() {}\n".into(),
            truncated: false,
            binary: false,
            utf8_valid: true,
            version: Some("v1".into()),
            readonly_reason: None,
        }));
        s.update_draft("ws1", "src/main.rs", "rascunho preservado\n".into());
        s.terminals.push(TerminalInfo {
            id: "sid-term-1".into(),
            workspace_id: Some("ws1".into()),
            title: "zsh".into(),
            cwd: "/tmp/p1".into(),
            state: flux_protocol::AgentState::Idle,
            message: None,
            exit_code: None,
        });
        s.sidebar_terminals
            .insert("ws1".into(), "sid-term-1".into());
        // Terminal principal e pergunta pendente para testar isolamento de foco.
        s.terminals.push(TerminalInfo {
            id: "main-term-1".into(),
            workspace_id: Some("ws1".into()),
            title: "main".into(),
            cwd: "/tmp/p1".into(),
            state: flux_protocol::AgentState::Idle,
            message: None,
            exit_code: None,
        });
        s.focused = Some("main-term-1".into());
        s.screens
            .insert("main-term-1".into(), crate::state::Screen::default());
        s.pending_questions.insert(
            "main-term-1".into(),
            flux_protocol::QuestionRequest {
                request_id: "q-side".into(),
                thread_id: "main-term-1".into(),
                questions: vec![flux_protocol::QuestionSpec {
                    question: "Confirma?".into(),
                    options: vec!["Sim".into(), "Não".into()],
                    multi_select: false,
                }],
            },
        );
        let _ = s.take_sent_messages();
        cx.notify();
    });
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    // Terminal lateral não aparece na barra de abas principal.
    assert!(store.read_with(cx, |s, _| {
        !s.all_tabs().iter().any(|t| t.id == "sid-term-1")
    }));

    // Alternar para Navegador ativa browser.watch e preserva rascunho.
    let br_btn = cx.debug_bounds("rp-mode-browser").unwrap();
    cx.simulate_click(br_btn.center(), gpui::Modifiers::default());
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(store.read_with(cx, |s, _| s.browser.open));
    store.update(cx, |s, _| s.browser.url = "http://localhost:5173".into());
    assert_eq!(
        store.read_with(cx, |s, _| s
            .draft_for("ws1", "src/main.rs")
            .map(|d| d.content.clone())),
        Some("rascunho preservado\n".into())
    );

    // Alternar para Terminal pausa transmissão (browser.unwatch) preservando URL/sessão,
    // e anexa PTY existente sem criar outro.
    assert!(store.read_with(cx, |s, _| s.is_browser_watching()));
    let _ = store.read_with(cx, |s, _| s.take_sent_messages());
    let term_btn = cx.debug_bounds("rp-mode-terminal").unwrap();
    cx.simulate_click(term_btn.center(), gpui::Modifiers::default());
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    let sent_to_term = store.read_with(cx, |s, _| s.take_sent_messages());
    assert!(
        sent_to_term
            .iter()
            .any(|m| m["method"] == "terminal.attach" && m["params"]["id"] == "sid-term-1")
    );
    assert!(
        !sent_to_term
            .iter()
            .any(|m| m["method"] == "terminal.create")
    );
    assert!(
        sent_to_term
            .iter()
            .any(|m| m["method"] == "browser.unwatch")
    );
    assert!(store.read_with(cx, |s, _| !s.is_browser_watching()
        && s.browser.open
        && s.browser.url == "http://localhost:5173"));

    // Com foco no terminal lateral, teclas vão ao PTY lateral e não ao principal nem às perguntas.
    cx.update(|window, app| {
        shell.update(app, |shell, cx| {
            window.focus(&shell.sidebar_terminal_focus, cx);
        });
    });
    for k in ["1", "down", "enter", "a"] {
        cx.dispatch_keystroke(win, gpui::Keystroke::parse(k).unwrap());
    }
    let key_sent = store.read_with(cx, |s, _| s.take_sent_messages());
    assert!(
        key_sent
            .iter()
            .any(|m| m["method"] == "terminal.input" && m["params"]["id"] == "sid-term-1"),
        "esperado input no terminal lateral: {key_sent:?}"
    );
    assert!(
        !key_sent
            .iter()
            .any(|m| m["method"] == "terminal.input" && m["params"]["id"] == "main-term-1")
    );
    assert!(
        !key_sent
            .iter()
            .any(|m| m["method"] == "acp.answer_question")
    );

    // Alternar para Arquivos destaca (detach) sem matar (kill) o PTY nem perder a sessão do navegador.
    let files_btn = cx.debug_bounds("rp-mode-files").unwrap();
    cx.simulate_click(files_btn.center(), gpui::Modifiers::default());
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    let sent_to_files = store.read_with(cx, |s, _| s.take_sent_messages());
    assert!(
        sent_to_files
            .iter()
            .any(|m| m["method"] == "terminal.detach" && m["params"]["id"] == "sid-term-1")
    );
    assert!(!sent_to_files.iter().any(|m| m["method"] == "terminal.kill"));
    assert!(store.read_with(cx, |s, _| !s.is_browser_watching() && s.browser.open));
    assert!(cx.debug_bounds("editor-banner-unsaved").is_some());

    // Voltar para Navegador reativa browser.watch com a URL preservada.
    let _ = store.read_with(cx, |s, _| s.take_sent_messages());
    let br_btn2 = cx.debug_bounds("rp-mode-browser").unwrap();
    cx.simulate_click(br_btn2.center(), gpui::Modifiers::default());
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    let sent_back_br = store.read_with(cx, |s, _| s.take_sent_messages());
    assert!(sent_back_br.iter().any(|m| m["method"] == "browser.watch"));
    assert!(store.read_with(cx, |s, _| s.is_browser_watching()
        && s.browser.url == "http://localhost:5173"));
    let files_btn2 = cx.debug_bounds("rp-mode-files").unwrap();
    cx.simulate_click(files_btn2.center(), gpui::Modifiers::default());
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }

    // Plugin posicionado à direita convive com o painel e Ctrl+B traz o painel de volta sem fechar o plugin.
    store.update(cx, |s, cx| {
        s.plugin_blocks.push(PluginBlockInstance {
            id: "blk-right-1".into(),
            plugin_id: "uso".into(),
            block_id: "painel".into(),
            title: "Uso & TPS".into(),
            workspace_id: Some("ws1".into()),
            kind: "ui".into(),
            terminal_id: None,
            root: None,
        });
        s.dock_active
            .insert(crate::state::dock::Place::Right, "blk-right-1".into());
        cx.notify();
    });
    shell.update(cx, |shell, cx| shell.toggle_review(cx));
    assert!(store.read_with(cx, |s, _| {
        !s.dock_active
            .contains_key(&crate::state::dock::Place::Right)
    }));
    assert!(store.read_with(cx, |s, _| {
        s.plugin_blocks.iter().any(|b| b.id == "blk-right-1")
    }));

    // Reconciliação após reconexão mantém sid-term-1 vivo no daemon e poda entrada adulterada de outro workspace.
    store.update(cx, |s, _| {
        s.sidebar_terminals
            .insert("ws2".into(), "sid-term-1".into());
        s.pane_slots.push("main-term-1".into());
        s.sidebar_terminals
            .insert("ws1_hijack".into(), "main-term-1".into());
        s.terminals = vec![
            TerminalInfo {
                id: "sid-term-1".into(),
                workspace_id: Some("ws1".into()),
                title: "zsh".into(),
                cwd: "/tmp/p1".into(),
                state: flux_protocol::AgentState::Idle,
                message: None,
                exit_code: None,
            },
            TerminalInfo {
                id: "main-term-1".into(),
                workspace_id: Some("ws1_hijack".into()),
                title: "main".into(),
                cwd: "/tmp/p1".into(),
                state: flux_protocol::AgentState::Idle,
                message: None,
                exit_code: None,
            },
        ];
        s.reconcile_sidebar_terminals(1);
        assert_eq!(s.sidebar_terminal_id("ws1"), Some("sid-term-1"));
        assert_eq!(s.sidebar_terminal_id("ws2"), None);
        assert_eq!(s.sidebar_terminal_id("ws1_hijack"), None);

        // Se o daemon reiniciar e terminal.list vier vazio, poda sid-term-1.
        s.terminals.clear();
        s.reconcile_sidebar_terminals(2);
        assert_eq!(s.sidebar_terminal_id("ws1"), None);
    });
}

#[gpui::test]
fn neon_review_regressions_resize_attach_backoff_create_race_browser_dismiss_and_focus(
    cx: &mut gpui::TestAppContext,
) {
    use flux_protocol::{PluginBlockInstance, Project, TerminalInfo, Workspace};

    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    let store = shell.update(cx, |shell, _| shell.store.clone());
    let win = cx.windows()[0];

    // (5) focused_project não usa ws_id como project_id enquanto workspaces não carregou.
    store.update(cx, |s, _| {
        s.workspace = Some("ws-loading".into());
        assert_eq!(s.focused_project(), None);
    });

    // (1) resize não grava sizes nem envia RPC desconectado ou sem screen; reemite após reconexão.
    store.update(cx, |s, _| {
        s.connected = false;
        let _ = s.take_sent_messages();
        s.resize("term-r", 80, 24);
        assert!(s.take_sent_messages().is_empty());

        s.connected = true;
        s.resize("term-r", 80, 24); // sem screen anexado
        assert!(s.take_sent_messages().is_empty());

        s.screens
            .insert("term-r".into(), crate::state::Screen::default());
        s.resize("term-r", 80, 24);
        let sent = s.take_sent_messages();
        assert!(
            sent.iter()
                .any(|m| m["method"] == "terminal.resize" && m["params"]["cols"] == 80)
        );
        // Mesmo tamanho depois não reenvia.
        s.resize("term-r", 80, 24);
        assert!(s.take_sent_messages().is_empty());
    });

    // Prepara projetos/workspaces/plugin Chrome ativo.
    store.update(cx, |s, cx| {
        s.connected = true;
        s.terminals_loaded = false;
        s.projects = vec![Project {
            id: "p1".into(),
            name: "p1".into(),
            root_path: "/tmp/p1".into(),
        }];
        s.workspaces = vec![Workspace {
            id: "ws1".into(),
            project_id: "p1".into(),
            name: "main".into(),
            branch: Some("main".into()),
            path: "/tmp/p1".into(),
            is_worktree: false,
        }];
        s.workspace = Some("ws1".into());
        s.official = vec![OfficialPlugin {
            id: "browser".into(),
            name: "Navegador".into(),
            installed: true,
            enabled: true,
            engine: "chrome".into(),
            engines: vec!["chrome".into()],
            enabled_engines: vec!["chrome".into()],
            ..OfficialPlugin::default()
        }];
        assert_eq!(s.focused_project().as_deref(), Some("p1"));
        s.sidebar_terminals.insert("ws1".into(), "stale-1".into());
        let _ = s.take_sent_messages();

        // (2) sync_sidebar_terminal NÃO anexa nem cria antes de terminals_loaded.
        s.sync_sidebar_terminal(true);
        assert!(s.take_sent_messages().is_empty());

        // Após terminals_loaded, anexa; erro transitório aplica backoff sem loop quente.
        s.terminals_loaded = true;
        s.terminals.push(TerminalInfo {
            id: "stale-1".into(),
            workspace_id: Some("ws1".into()),
            title: "zsh".into(),
            cwd: "/tmp/p1".into(),
            state: flux_protocol::AgentState::Idle,
            message: None,
            exit_code: None,
        });
        s.sync_sidebar_terminal(true);
        let attach_id = s.last_sent_id();
        let sent = s.take_sent_messages();
        assert!(
            sent.iter()
                .any(|m| m["method"] == "terminal.attach" && m["params"]["id"] == "stale-1")
        );

        s.on_message(serde_json::json!({
            "id": attach_id,
            "error": {"code": -32000, "message": "erro temporário"}
        }));
        s.sync_sidebar_terminal(true);
        assert!(
            s.take_sent_messages().is_empty(),
            "backoff deve impedir loop quente de attach"
        );

        // Erro 'não encontrado' poda o ID e dispara terminal.list para reconciliar.
        s.retry_sidebar_terminal("ws1");
        let attach_id2 = s.last_sent_id();
        let _ = s.take_sent_messages();
        s.on_message(serde_json::json!({
            "id": attach_id2,
            "error": {"code": -32000, "message": "terminal não encontrado: stale-1"}
        }));
        assert_eq!(s.sidebar_terminal_id("ws1"), None);
        let after_missing = s.take_sent_messages();
        assert!(after_missing.iter().any(|m| m["method"] == "terminal.list"));

        // (6) terminal.create concorrente invalidado por restart mata o PTY órfão.
        s.sync_sidebar_terminal(true);
        let old_create_id = s.last_sent_id();
        let _ = s.take_sent_messages();
        s.restart_sidebar_terminal("ws1");
        let new_create_id = s.last_sent_id();
        let _ = s.take_sent_messages();

        // Resposta do create antigo chega depois: deve matar orphan-1 imediatamente e não registrar.
        s.on_message(serde_json::json!({
            "id": old_create_id,
            "result": {
                "id": "orphan-1",
                "workspace_id": "ws1",
                "title": "zsh",
                "cwd": "/tmp/p1",
                "state": "idle",
                "message": null,
                "exit_code": null
            }
        }));
        let killed = s.take_sent_messages();
        assert!(
            killed
                .iter()
                .any(|m| m["method"] == "terminal.kill" && m["params"]["id"] == "orphan-1")
        );
        assert_eq!(s.sidebar_terminal_id("ws1"), None);

        // Resposta do create novo é aceita.
        s.on_message(serde_json::json!({
            "id": new_create_id,
            "result": {
                "id": "fresh-2",
                "workspace_id": "ws1",
                "title": "zsh",
                "cwd": "/tmp/p1",
                "state": "idle",
                "message": null,
                "exit_code": null
            }
        }));
        assert_eq!(s.sidebar_terminal_id("ws1"), Some("fresh-2"));
        cx.notify();
    });

    // (4) Ação do agente em background não sobrescreve preferência nem abre painel após dismiss;
    // `@flux-browser` usa modo temporário sem sobrescrever `right_panel_modes`.
    shell.update(cx, |shell, cx| {
        shell.right_panel_modes.insert("p1".into(), "files".into());
        shell.open_review(cx);
        shell.review_animate = false;
    });
    store.update(cx, |s, cx| {
        s.on_message(serde_json::json!({
            "method": "plugin.event",
            "params": {"kind": "browser", "data": {"action": "click"}}
        }));
        assert!(!s.browser.panel_requested);
        assert!(s.browser.agent_activity);
        cx.notify();
    });
    assert_eq!(
        shell.read_with(cx, |s, cx| s.current_right_panel_mode(cx)),
        super::RightPanelMode::Files
    );

    // `@flux-browser` abre temporariamente sem sobrescrever `p1 -> files`.
    store.update(cx, |s, cx| {
        s.prompt("t1", "@flux-browser chromium", &[]);
        cx.notify();
    });
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert_eq!(
        shell.read_with(cx, |s, cx| s.current_right_panel_mode(cx)),
        super::RightPanelMode::Browser
    );
    assert_eq!(
        shell.read_with(cx, |s, _| s.right_panel_modes.get("p1").cloned()),
        Some("files".into())
    );

    // Fechar no modo Navegador ativa dismissed e pausa watch; ação de agente não reabre.
    shell.update(cx, |shell, cx| shell.close_review(cx));
    assert!(store.read_with(cx, |s, _| s.browser.dismissed && !s.is_browser_watching()));
    store.update(cx, |s, cx| {
        s.on_message(serde_json::json!({
            "method": "plugin.event",
            "params": {"kind": "browser", "data": {"action": "open"}}
        }));
        assert!(!s.browser.panel_requested);
        assert!(!s.browser.agent_activity);
        cx.notify();
    });

    // (9) Reabrir após fechar restaura a última opção salva (mesmo se picker override estava ativo).
    shell.update(cx, |shell, cx| {
        shell.review_open = true;
        shell.review_closing = false;
        shell.review_animate = false;
        shell.right_panel_picker_for = Some("p1".into());
        shell.close_review(cx);
        assert!(shell.right_panel_picker_for.is_none());
        shell.review_open = true;
        shell.review_closing = false;
        shell.review_animate = false;
        assert_eq!(
            shell.current_right_panel_mode(cx),
            super::RightPanelMode::Files
        );
    });

    // (7) editor_input_focused e Esc de save_as não interferem quando fora do modo Arquivos;
    // Esc no terminal lateral continua indo para o PTY (`\x1b`).
    store.update(cx, |s, _| {
        s.ws_file_ws = Some("ws1".into());
        s.ws_file = Some(std::sync::Arc::new(flux_protocol::FileContent {
            path: "src/main.rs".into(),
            content: "base\n".into(),
            truncated: false,
            binary: false,
            utf8_valid: true,
            version: Some("v1".into()),
            readonly_reason: None,
        }));
        s.update_draft("ws1", "src/main.rs", "rascunho\n".into());
        s.set_save_as_open("ws1", "src/main.rs", true);
    });
    cx.update(|window, app| {
        shell.update(app, |shell, cx| {
            shell.save_as_target = Some(("ws1".into(), "src/main.rs".into()));
            shell
                .right_panel_modes
                .insert("p1".into(), "terminal".into());
            window.focus(&shell.sidebar_terminal_focus, cx);
            assert!(!shell.editor_input_focused(window, cx));
            cx.notify();
        });
    });
    for _ in 0..2 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    let _ = store.read_with(cx, |s, _| s.take_sent_messages());
    cx.dispatch_keystroke(win, gpui::Keystroke::parse("escape").unwrap());
    assert!(
        shell.read_with(cx, |s, _| s.save_as_target.is_some()),
        "Esc no terminal não deve fechar save_as oculto"
    );
    let esc_sent = store.read_with(cx, |s, _| s.take_sent_messages());
    assert!(
        esc_sent.iter().any(|m| {
            m["method"] == "terminal.input"
                && m["params"]["id"] == "fresh-2"
                && m["params"]["data"] == "Gw==" // base64("\x1b")
        }),
        "Esc no terminal lateral deveria ir para o PTY: {esc_sent:?}"
    );

    // (8) Recuperação de rascunho órfão limpa plugin ativo em Place::Right.
    store.update(cx, |s, cx| {
        s.plugin_blocks.push(PluginBlockInstance {
            id: "blk-cover-1".into(),
            plugin_id: "uso".into(),
            block_id: "painel".into(),
            title: "Uso".into(),
            workspace_id: Some("ws1".into()),
            kind: "ui".into(),
            terminal_id: None,
            root: None,
        });
        s.dock_active
            .insert(crate::state::dock::Place::Right, "blk-cover-1".into());
        s.open_orphan_recovery = true;
        cx.notify();
    });
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(store.read_with(cx, |s, _| {
        !s.dock_active
            .contains_key(&crate::state::dock::Place::Right)
    }));
    assert_eq!(
        shell.read_with(cx, |s, cx| s.current_right_panel_mode(cx)),
        super::RightPanelMode::Files
    );
}

#[gpui::test]
fn neon_recheck_browser_reopen_palette_focus_readonly_and_errors(cx: &mut gpui::TestAppContext) {
    use crate::shell::PaletteAction;
    use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
    use flux_protocol::{FileContent, Project, TerminalInfo, Workspace};
    use gpui_kit::Focusable;

    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    let store = shell.update(cx, |shell, _| shell.store.clone());
    let win = cx.windows()[0];

    store.update(cx, |s, cx| {
        s.connected = true;
        s.terminals_loaded = true;
        s.projects = vec![Project {
            id: "p1".into(),
            name: "p1".into(),
            root_path: "/tmp/p1".into(),
        }];
        s.workspaces = vec![Workspace {
            id: "ws1".into(),
            project_id: "p1".into(),
            name: "main".into(),
            branch: Some("main".into()),
            path: "/tmp/p1".into(),
            is_worktree: false,
        }];
        s.workspace = Some("ws1".into());
        s.official = vec![OfficialPlugin {
            id: "browser".into(),
            name: "Navegador".into(),
            installed: true,
            enabled: true,
            engine: "chrome".into(),
            engines: vec!["chrome".into()],
            enabled_engines: vec!["chrome".into()],
            ..OfficialPlugin::default()
        }];
        s.terminals.push(TerminalInfo {
            id: "main-t".into(),
            workspace_id: Some("ws1".into()),
            title: "main".into(),
            cwd: "/tmp/p1".into(),
            state: flux_protocol::AgentState::Idle,
            message: None,
            exit_code: None,
        });
        s.focused = Some("main-t".into());
        s.screens
            .insert("main-t".into(), crate::state::Screen::default());
        s.pending_questions.insert(
            "main-t".into(),
            flux_protocol::QuestionRequest {
                request_id: "q-rp".into(),
                thread_id: "main-t".into(),
                questions: vec![flux_protocol::QuestionSpec {
                    question: "Prosseguir?".into(),
                    options: vec!["Sim".into(), "Não".into()],
                    multi_select: false,
                }],
            },
        );
        cx.notify();
    });

    // 1) Restauração de modo browser salvo (open=false, watching=false) liga watch, seta open=true
    //    e aceita browser.url e browser.frame efetivamente.
    let _ = store.read_with(cx, |s, _| s.take_sent_messages());
    shell.update(cx, |shell, cx| {
        shell
            .right_panel_modes
            .insert("p1".into(), "browser".into());
        shell.review_open = true;
        shell.review_closing = false;
        shell.review_animate = false;
        cx.notify();
    });
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    let sent_restore = store.read_with(cx, |s, _| s.take_sent_messages());
    assert!(sent_restore.iter().any(|m| m["method"] == "browser.watch"));
    assert!(store.read_with(cx, |s, _| s.browser.open && s.is_browser_watching()));

    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
        .encode(&[10, 20, 30], 1, 1, image::ExtendedColorType::Rgb8)
        .unwrap();
    let frame_json = serde_json::json!({
        "data": BASE64.encode(jpeg),
        "width": 640,
        "height": 480
    });
    store.update(cx, |s, _| {
        assert!(s.on_message(serde_json::json!({
            "method": "browser.url",
            "params": {"url": "http://localhost:3000/ok"}
        })));
        assert_eq!(s.browser.url, "http://localhost:3000/ok");
        let shot = crate::state::browser::Shot::decode(&frame_json).unwrap();
        assert!(s.on_browser_frame(shot));
        assert!(s.browser.shot.is_some());
    });

    // Fechar (Ctrl+B) e reabrir (Ctrl+B) no modo Navegador limpa dismissed e religa watch.
    shell.update(cx, |shell, cx| shell.close_review(cx));
    assert!(store.read_with(cx, |s, _| s.browser.dismissed && !s.is_browser_watching()));
    let _ = store.read_with(cx, |s, _| s.take_sent_messages());
    shell.update(cx, |shell, cx| {
        shell.open_review(cx);
        shell.review_animate = false;
    });
    let sent_reopen = store.read_with(cx, |s, _| s.take_sent_messages());
    assert!(sent_reopen.iter().any(|m| m["method"] == "browser.watch"));
    assert!(store.read_with(cx, |s, _| !s.browser.dismissed
        && s.browser.open
        && s.is_browser_watching()));

    // 2) PaletteAction::OpenFile limpa browser_temp_for após @flux-browser.
    shell.update(cx, |shell, cx| {
        shell
            .right_panel_modes
            .insert("p1".into(), "terminal".into());
        shell.browser_temp_for = Some("p1".into());
        assert_eq!(
            shell.current_right_panel_mode(cx),
            super::RightPanelMode::Browser
        );
    });
    cx.update(|window, app| {
        shell.update(app, |shell, cx| {
            shell.run_palette_action(PaletteAction::OpenFile("src/a.rs".into()), window, cx);
            assert!(shell.browser_temp_for.is_none());
            assert_eq!(
                shell.current_right_panel_mode(cx),
                super::RightPanelMode::Files
            );
        });
    });

    // 4a) Arquivo readonly/binário em Files foca file_search (nunca file_editor desmontado).
    store.update(cx, |s, _| {
        s.selected_files.insert("ws1".into(), "bin.dat".into());
        s.ws_file_ws = Some("ws1".into());
        s.ws_file = Some(std::sync::Arc::new(FileContent {
            path: "bin.dat".into(),
            content: String::new(),
            truncated: false,
            binary: true,
            utf8_valid: true,
            version: None,
            readonly_reason: None,
        }));
        assert!(!s.has_editable_file());
    });
    cx.update(|window, app| {
        shell.update(app, |shell, cx| {
            shell.set_right_panel_mode(super::RightPanelMode::Files, window, cx);
            assert!(
                shell
                    .file_search
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
            assert!(
                !shell
                    .file_editor
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
        });
    });

    // 3a) Picker navega por Tab/Shift+Tab/setas e não vaza teclas para pending_questions/PTY.
    cx.update(|window, app| {
        shell.update(app, |shell, cx| {
            shell.set_right_panel_mode(super::RightPanelMode::Picker, window, cx);
            assert!(shell.right_panel_focus.pick_files.is_focused(window));
        });
    });
    for _ in 0..2 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    cx.dispatch_keystroke(win, gpui::Keystroke::parse("tab").unwrap());
    assert!(cx.update(|window, app| {
        shell
            .read(app)
            .right_panel_focus
            .pick_browser
            .is_focused(window)
    }));
    cx.dispatch_keystroke(win, gpui::Keystroke::parse("down").unwrap());
    assert!(cx.update(|window, app| {
        shell
            .read(app)
            .right_panel_focus
            .pick_terminal
            .is_focused(window)
    }));
    cx.dispatch_keystroke(win, gpui::Keystroke::parse("shift-tab").unwrap());
    assert!(cx.update(|window, app| {
        shell
            .read(app)
            .right_panel_focus
            .pick_browser
            .is_focused(window)
    }));
    let _ = store.read_with(cx, |s, _| s.take_sent_messages());
    for k in ["1", "a"] {
        cx.dispatch_keystroke(win, gpui::Keystroke::parse(k).unwrap());
    }
    assert!(store.read_with(cx, |s, _| s.pending_questions.contains_key("main-t")));
    assert!(store.read_with(cx, |s, _| {
        !s.take_sent_messages()
            .iter()
            .any(|m| m["method"] == "terminal.input")
    }));

    // 4b + 3b) Ativar/desativar Chrome move foco fora de handles desmontados; botões indisponíveis
    //          navegam por Tab/setas e isolam teclas de pending_questions/PTY.
    cx.update(|window, app| {
        shell.update(app, |shell, cx| {
            shell.set_right_panel_mode(super::RightPanelMode::Browser, window, cx);
            assert!(shell.browser_focus.is_focused(window));
        });
    });
    store.update(cx, |s, cx| {
        s.official[0].enabled = false;
        cx.notify();
    });
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(cx.update(|window, app| {
        shell
            .read(app)
            .right_panel_focus
            .br_settings
            .is_focused(window)
    }));
    cx.dispatch_keystroke(win, gpui::Keystroke::parse("tab").unwrap());
    assert!(cx.update(|window, app| {
        shell
            .read(app)
            .right_panel_focus
            .br_retry
            .is_focused(window)
    }));
    let _ = store.read_with(cx, |s, _| s.take_sent_messages());
    for k in ["1", "a"] {
        cx.dispatch_keystroke(win, gpui::Keystroke::parse(k).unwrap());
    }
    assert!(store.read_with(cx, |s, _| s.pending_questions.contains_key("main-t")));
    assert!(store.read_with(cx, |s, _| {
        !s.take_sent_messages()
            .iter()
            .any(|m| m["method"] == "terminal.input")
    }));

    // Reativar Chrome move foco para fora dos botões desmontados.
    store.update(cx, |s, cx| {
        s.official[0].enabled = true;
        cx.notify();
    });
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(cx.update(|window, app| {
        let sh = shell.read(app);
        !sh.right_panel_focus.is_browser_unavail_focused(window)
            && (sh.browser_focus.is_focused(window)
                || sh
                    .browser_url
                    .read(app)
                    .focus_handle(app)
                    .is_focused(window))
    }));

    // 5) Recuperar terminal inexistente não polui erro global; desconexão limpa sidebar_terminal_errors.
    store.update(cx, |s, cx| {
        s.error = None;
        s.sidebar_terminals.insert("ws1".into(), "gone-1".into());
        s.terminals.push(TerminalInfo {
            id: "gone-1".into(),
            workspace_id: Some("ws1".into()),
            title: "zsh".into(),
            cwd: "/tmp/p1".into(),
            state: flux_protocol::AgentState::Idle,
            message: None,
            exit_code: None,
        });
        s.sync_sidebar_terminal(true);
        let attach_id = s.last_sent_id();
        s.on_message(serde_json::json!({
            "id": attach_id,
            "error": {"code": -32000, "message": "terminal não encontrado: gone-1"}
        }));
        assert_eq!(s.error, None);
        assert_eq!(s.sidebar_terminal_id("ws1"), None);

        s.sidebar_terminal_errors
            .insert("ws1".into(), "erro antigo".into());
        s.disconnect_for_test(cx);
        assert!(s.sidebar_terminal_errors.is_empty());
    });
}

#[gpui::test]
fn neon_project_switch_browser_watch_settings_and_mounted_focus_recovery(
    cx: &mut gpui::TestAppContext,
) {
    use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
    use flux_protocol::{Project, Workspace};
    use gpui_kit::Focusable;

    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    let store = shell.update(cx, |shell, _| shell.store.clone());
    let win = cx.windows()[0];

    store.update(cx, |s, cx| {
        s.connected = true;
        s.terminals_loaded = true;
        s.projects = vec![
            Project {
                id: "p1".into(),
                name: "p1".into(),
                root_path: "/tmp/p1".into(),
            },
            Project {
                id: "p2".into(),
                name: "p2".into(),
                root_path: "/tmp/p2".into(),
            },
        ];
        s.workspaces = vec![
            Workspace {
                id: "ws1".into(),
                project_id: "p1".into(),
                name: "main".into(),
                branch: Some("main".into()),
                path: "/tmp/p1".into(),
                is_worktree: false,
            },
            Workspace {
                id: "ws2".into(),
                project_id: "p2".into(),
                name: "main".into(),
                branch: Some("main".into()),
                path: "/tmp/p2".into(),
                is_worktree: false,
            },
        ];
        s.workspace = Some("ws1".into());
        s.official = vec![OfficialPlugin {
            id: "browser".into(),
            name: "Navegador".into(),
            installed: true,
            enabled: true,
            engine: "chrome".into(),
            engines: vec!["chrome".into()],
            enabled_engines: vec!["chrome".into()],
            ..OfficialPlugin::default()
        }];
        cx.notify();
    });
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));

    // (1) Fechar browser em p1 -> abrir p2 em Files -> voltar p1 (Browser) limpa dismissed e religa watch + frames.
    shell.update(cx, |shell, cx| {
        shell
            .right_panel_modes
            .insert("p1".into(), "browser".into());
        shell.right_panel_modes.insert("p2".into(), "files".into());
        shell.open_review(cx);
        shell.review_animate = false;
    });
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(store.read_with(cx, |s, _| s.is_browser_watching()));

    shell.update(cx, |shell, cx| shell.close_review(cx));
    assert!(store.read_with(cx, |s, _| s.browser.dismissed && !s.is_browser_watching()));

    store.update(cx, |s, cx| s.select_workspace(Some("ws2".into()), cx));
    shell.update(cx, |shell, cx| {
        shell.open_review(cx);
        shell.review_animate = false;
    });
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(store.read_with(cx, |s, _| s.browser.dismissed && !s.is_browser_watching()));

    store.update(cx, |s, cx| s.select_workspace(Some("ws1".into()), cx));
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    // p1 ficou fechado e continua assim, mesmo com o painel aberto em p2.
    assert!(!shell.read_with(cx, |s, _| s.review_open));
    let _ = store.read_with(cx, |s, _| s.take_sent_messages());
    shell.update(cx, |shell, cx| {
        shell.open_review(cx);
        shell.review_animate = false;
    });
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    let sent_back = store.read_with(cx, |s, _| s.take_sent_messages());
    assert!(
        sent_back.iter().any(|m| m["method"] == "browser.watch"),
        "reabrir o browser em p1 deve religar watch: {sent_back:?}"
    );
    assert!(store.read_with(cx, |s, _| !s.browser.dismissed
        && s.browser.open
        && s.is_browser_watching()));

    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
        .encode(&[1, 2, 3], 1, 1, image::ExtendedColorType::Rgb8)
        .unwrap();
    let frame_json = serde_json::json!({"data": BASE64.encode(jpeg), "width": 320, "height": 240});
    store.update(cx, |s, _| {
        assert!(s.on_browser_frame(crate::state::browser::Shot::decode(&frame_json).unwrap()));
    });

    // Enquanto Settings está aberto, browser.unwatch é enviado e open_review não religa watch.
    let _ = store.read_with(cx, |s, _| s.take_sent_messages());
    shell.update(cx, |shell, cx| shell.open_settings(cx));
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(store.read_with(cx, |s, _| !s.is_browser_watching()));
    let _ = store.read_with(cx, |s, _| s.take_sent_messages());
    shell.update(cx, |shell, cx| shell.open_review(cx));
    let sent_settings = store.read_with(cx, |s, _| s.take_sent_messages());
    assert!(!sent_settings.iter().any(|m| m["method"] == "browser.watch"));
    shell.update(cx, |shell, cx| shell.close_settings(cx));
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(store.read_with(cx, |s, _| s.is_browser_watching()));

    // (2a) sidebar_terminal_focus montado em loading/error/empty preserva atalho Ctrl+B.
    store.update(cx, |s, _| {
        s.sidebar_terminal_errors
            .insert("ws1".into(), "falha ao criar".into());
    });
    cx.update(|window, app| {
        shell.update(app, |shell, cx| {
            shell.review_animate = false;
            shell.set_right_panel_mode(super::RightPanelMode::Terminal, window, cx);
            assert!(shell.sidebar_terminal_focus.is_focused(window));
        });
    });
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(cx.debug_bounds("rp-terminal-error").is_some());
    assert!(cx.update(|window, app| shell.read(app).sidebar_terminal_focus.is_focused(window)));
    // Ctrl+B fecha o painel normalmente com o foco no estado de erro do terminal.
    cx.dispatch_keystroke(win, gpui::Keystroke::parse("ctrl-b").unwrap());
    assert!(shell.read_with(cx, |s, _| s.review_closing || !s.review_open));

    // (2b) save_as_input desmontado com Files ativo recupera foco para file_search/file_editor,
    //      inclusive ao trocar de arquivo ou workspace com salvar-como aberto no anterior.
    cx.update(|window, app| {
        shell.update(app, |shell, cx| {
            shell.review_open = true;
            shell.review_closing = false;
            shell.review_animate = false;
            shell.save_as_target = None;
            shell.right_panel_modes.insert("p1".into(), "files".into());
            let fh = shell.save_as_input.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
            cx.notify();
        });
    });
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(cx.update(|window, app| {
        let sh = shell.read(app);
        !sh.save_as_input
            .read(app)
            .focus_handle(app)
            .is_focused(window)
            && sh
                .file_search
                .read(app)
                .focus_handle(app)
                .is_focused(window)
    }));

    // Troca de arquivo com save_as_open=true em ws1/a.rs para arquivo editável ws1/b.rs -> foca file_editor.
    store.update(cx, |s, cx| {
        s.selected_files.insert("ws1".into(), "a.rs".into());
        s.ws_file_ws = Some("ws1".into());
        s.ws_file = Some(std::sync::Arc::new(flux_protocol::FileContent {
            path: "a.rs".into(),
            content: "fn a() {}\n".into(),
            truncated: false,
            binary: false,
            utf8_valid: true,
            version: Some("v1".into()),
            readonly_reason: None,
        }));
        s.update_draft("ws1", "a.rs", "fn a() { /* edit */ }\n".into());
        s.set_save_as_open("ws1", "a.rs", true);
        cx.notify();
    });
    cx.update(|window, app| {
        shell.update(app, |shell, cx| {
            shell.save_as_target = Some(("ws1".into(), "a.rs".into()));
            let fh = shell.save_as_input.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
            cx.notify();
        });
    });
    // Troca para arquivo editável ws1/b.rs (save_as_target continua Some(("ws1","a.rs"))!).
    store.update(cx, |s, cx| {
        s.selected_files.insert("ws1".into(), "b.rs".into());
        s.ws_file_ws = Some("ws1".into());
        s.ws_file = Some(std::sync::Arc::new(flux_protocol::FileContent {
            path: "b.rs".into(),
            content: "fn b() {}\n".into(),
            truncated: false,
            binary: false,
            utf8_valid: true,
            version: Some("v1".into()),
            readonly_reason: None,
        }));
        cx.notify();
    });
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(cx.update(|window, app| {
        let sh = shell.read(app);
        !sh.save_as_input
            .read(app)
            .focus_handle(app)
            .is_focused(window)
            && sh
                .file_editor
                .read(app)
                .focus_handle(app)
                .is_focused(window)
    }));

    // Troca para arquivo não editável ws1/bin.dat -> foca file_search.
    cx.update(|window, app| {
        shell.update(app, |shell, cx| {
            let fh = shell.save_as_input.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
            cx.notify();
        });
    });
    store.update(cx, |s, cx| {
        s.selected_files.insert("ws1".into(), "bin.dat".into());
        s.ws_file_ws = Some("ws1".into());
        s.ws_file = Some(std::sync::Arc::new(flux_protocol::FileContent {
            path: "bin.dat".into(),
            content: String::new(),
            truncated: false,
            binary: true,
            utf8_valid: true,
            version: None,
            readonly_reason: None,
        }));
        cx.notify();
    });
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(cx.update(|window, app| {
        let sh = shell.read(app);
        !sh.save_as_input
            .read(app)
            .focus_handle(app)
            .is_focused(window)
            && sh
                .file_search
                .read(app)
                .focus_handle(app)
                .is_focused(window)
    }));

    // Volta para ws1/a.rs (com save_as_open=true), foca save_as_input e troca de workspace para ws2 (Files, sem arquivo).
    store.update(cx, |s, cx| {
        s.selected_files.insert("ws1".into(), "a.rs".into());
        cx.notify();
    });
    cx.update(|window, app| {
        shell.update(app, |shell, cx| {
            let fh = shell.save_as_input.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
            cx.notify();
        });
    });
    store.update(cx, |s, cx| {
        s.select_workspace(Some("ws2".into()), cx);
    });
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(cx.update(|window, app| {
        let sh = shell.read(app);
        !sh.save_as_input
            .read(app)
            .focus_handle(app)
            .is_focused(window)
            && sh
                .file_search
                .read(app)
                .focus_handle(app)
                .is_focused(window)
    }));
}

#[gpui::test]
fn settings_are_grouped_and_each_option_has_one_page(cx: &mut gpui::TestAppContext) {
    cx.update(gpui_kit::init);
    let (shell, cx) = cx.add_window_view(Shell::new);
    shell.update(cx, |shell, cx| shell.open_settings(cx));
    let show = |cx: &mut gpui::VisualTestContext| {
        cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(900.)));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    };
    show(cx);
    // Abre em Geral, com idioma, avisos e movimento juntos.
    for id in [
        "language-system",
        "settings-notify",
        "settings-reduced-motion-toggle",
    ] {
        assert!(cx.debug_bounds(id).is_some(), "{id}");
    }
    // Sem o plugin de navegador, a página dele não aparece no menu.
    assert!(cx.debug_bounds("settings-nav-Orquestração").is_some());
    assert!(cx.debug_bounds("settings-nav-Navegador").is_none());
    for section in [
        SettingsSection::Appearance,
        SettingsSection::Providers,
        SettingsSection::Orchestration,
    ] {
        shell.update(cx, |shell, cx| shell.set_settings_section(section, cx));
        show(cx);
        assert!(cx.debug_bounds("settings-notify").is_none());
    }
    assert!(cx.debug_bounds("settings-nav-Computer use").is_some());
    shell.update(cx, |shell, cx| {
        shell.set_settings_section(SettingsSection::Computer, cx)
    });
    show(cx);
    assert!(cx.debug_bounds("computer-always").is_some());
    let store = shell.read_with(cx, |s, _| s.store.clone());
    store.update(cx, |s, cx| {
        s.official = vec![OfficialPlugin {
            id: "browser".into(),
            name: "Navegador".into(),
            installed: true,
            enabled: true,
            engines: vec!["chrome".into()],
            enabled_engines: vec!["chrome".into()],
            ..OfficialPlugin::default()
        }];
        cx.notify();
    });
    show(cx);
    assert!(cx.debug_bounds("settings-nav-Navegador").is_some());
}

#[gpui::test]
fn bot_work_creates_a_daily_routine_and_preserves_rejected_text(cx: &mut gpui::TestAppContext) {
    let (shell, cx) = hub(cx);
    shell.update_in(cx, |shell, window, cx| {
        shell.open_bot_chat(Some("y".into()), cx);
        shell.open_bot_work("y".into(), window, cx);
        let panel = shell.bot_work_panel.as_ref().unwrap();
        panel
            .name
            .update(cx, |input, cx| input.set_value("Resumo diário", window, cx));
        panel
            .instructions
            .update(cx, |input, cx| input.set_value("Resuma o git.", window, cx));
        panel
            .time
            .update(cx, |input, cx| input.set_value("09:30", window, cx));
    });
    cx.run_until_parked();
    click(cx, "bot-work-save");
    click(cx, "bot-work-save");
    let messages = sent(&shell, cx);
    let requests: Vec<_> = messages
        .iter()
        .filter(|m| m["method"] == "acp.bot_work_action")
        .collect();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["params"]["thread_id"], "y");
    assert_eq!(requests[0]["params"]["minute_of_day"], 570);
    assert_eq!(requests[0]["params"]["prompt"], "Resuma o git.");
    let store = shell.update(cx, |shell, _| shell.store.clone());
    store.update(cx, |store, cx| {
        assert!(store.on_message(json!({"id":requests[0]["id"],"error":{"message":"Recusado"}})));
        cx.notify();
    });
    cx.run_until_parked();
    shell.read_with(cx, |shell, cx| {
        assert_eq!(
            shell
                .bot_work_panel
                .as_ref()
                .unwrap()
                .name
                .read(cx)
                .value()
                .as_str(),
            "Resumo diário"
        )
    });
    click(cx, "bot-work-save");
    let retry = sent(&shell, cx)
        .into_iter()
        .find(|m| m["method"] == "acp.bot_work_action")
        .unwrap();
    store.update(cx, |store, cx| {
        assert!(store.on_message(json!({"id":retry["id"],"result":{}})));
        cx.notify();
    });
    cx.run_until_parked();
    shell.read_with(cx, |shell, cx| {
        assert!(
            shell
                .bot_work_panel
                .as_ref()
                .unwrap()
                .name
                .read(cx)
                .value()
                .is_empty()
        )
    });
}

#[gpui::test]
fn bot_work_delegates_once_and_preserves_independent_drafts(cx: &mut gpui::TestAppContext) {
    let (shell, cx) = hub(cx);
    let store = shell.update(cx, |shell, _| shell.store.clone());
    store.update(cx, |store, cx| {
        let mut other_project = store.bot_threads[0].clone();
        other_project.id = "other-project".into();
        other_project.workspace_id = "another-workspace".into();
        store.bot_threads.push(other_project);
        let mut other_mode = store.bot_threads[0].clone();
        other_mode.id = "other-mode".into();
        other_mode.mode = "autonomous".into();
        store.bot_threads.push(other_mode);
        cx.notify();
    });
    shell.update_in(cx, |shell, window, cx| {
        shell.open_bot_chat(Some("y".into()), cx);
        shell.open_bot_work("y".into(), window, cx);
        let panel = shell.bot_work_panel.as_ref().unwrap();
        panel.name.update(cx, |input, cx| {
            input.set_value("Rotina em edição", window, cx)
        });
        panel.instructions.update(cx, |input, cx| {
            input.set_value("Guarde este rascunho.", window, cx)
        });
        panel.delegation_task.update(cx, |input, cx| {
            input.set_value("Revise os testes e entregue um resumo.", window, cx)
        });
        window.focus(&panel.delegation_task.read(cx).focus_handle(cx), cx);
        assert!(shell.bot_work_input_focused(window, cx));
    });
    let unrelated = store.update(cx, |store, _| {
        store
            .bot_work_action("x", json!({"action":"run","id":"previous-routine"}))
            .unwrap()
    });
    sent(&shell, cx);
    click(cx, "work-kind-delegate");
    assert!(cx.debug_bounds("bot-delegate-y").is_none());
    assert!(cx.debug_bounds("bot-delegate-other-project").is_none());
    assert!(cx.debug_bounds("bot-delegate-other-mode").is_none());
    click(cx, "bot-delegate-x");
    click(cx, "bot-delegate-x");
    let messages = sent(&shell, cx);
    let requests: Vec<_> = messages
        .iter()
        .filter(|m| m["method"] == "acp.bot_work_action")
        .collect();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["params"]["thread_id"], "y");
    assert_eq!(requests[0]["params"]["action"], "delegate");
    assert_eq!(requests[0]["params"]["target_thread_id"], "x");
    assert_eq!(
        requests[0]["params"]["task"],
        "Revise os testes e entregue um resumo."
    );
    store.update(cx, |store, cx| {
        assert!(store.on_message(json!({"id":unrelated,"result":{}})));
        cx.notify();
    });
    cx.run_until_parked();
    click(cx, "bot-delegate-x");
    assert!(
        sent(&shell, cx)
            .iter()
            .all(|m| m["method"] != "acp.bot_work_action")
    );
    store.update(cx, |store, cx| {
        assert!(
            store.on_message(json!({"id":requests[0]["id"],"error":{"message":"Bot ocupado"}}))
        );
        cx.notify();
    });
    cx.run_until_parked();
    shell.read_with(cx, |shell, cx| {
        let panel = shell.bot_work_panel.as_ref().unwrap();
        assert_eq!(
            panel.delegation_task.read(cx).value().as_str(),
            "Revise os testes e entregue um resumo."
        );
        assert_eq!(panel.name.read(cx).value().as_str(), "Rotina em edição");
    });
    click(cx, "bot-delegate-x");
    let retry = sent(&shell, cx)
        .into_iter()
        .find(|m| m["method"] == "acp.bot_work_action")
        .unwrap();
    assert_eq!(
        retry["params"]["request_key"],
        requests[0]["params"]["request_key"]
    );
    store.update(cx, |store, cx| {
        assert!(store.on_message(json!({"id":retry["id"],"result":{}})));
        cx.notify();
    });
    cx.run_until_parked();
    shell.read_with(cx, |shell, cx| {
        let panel = shell.bot_work_panel.as_ref().unwrap();
        assert!(panel.delegation_task.read(cx).value().is_empty());
        assert_eq!(panel.name.read(cx).value().as_str(), "Rotina em edição");
        assert_eq!(
            panel.instructions.read(cx).value().as_str(),
            "Guarde este rascunho."
        );
    });
}

#[gpui::test]
fn bot_work_submits_code_once_with_a_retry_key(cx: &mut gpui::TestAppContext) {
    let (shell, cx) = hub(cx);
    shell.update_in(cx, |shell, window, cx| {
        shell.open_bot_work("y".into(), window, cx);
        shell
            .bot_work_panel
            .as_ref()
            .unwrap()
            .delegation_task
            .update(cx, |input, cx| {
                input.set_value("Implemente um teste pequeno.", window, cx);
            });
    });
    click(cx, "work-kind-code");
    sent(&shell, cx);
    click(cx, "bot-code-run");
    click(cx, "bot-code-run");
    let msgs = sent(&shell, cx);
    let mut requests = msgs.iter().filter(|m| m["method"] == "acp.bot_work_action");
    let request = requests.next().unwrap();
    assert!(requests.next().is_none());
    assert_eq!(request["params"]["action"], "code_run");
    assert_eq!(request["params"]["task"], "Implemente um teste pequeno.");
    assert_eq!(request["params"]["thread_id"], "y");
    assert!(
        !request["params"]["request_key"]
            .as_str()
            .unwrap()
            .is_empty()
    );
}

#[gpui::test]
fn bot_work_proposal_sends_only_the_selected_review_action(cx: &mut gpui::TestAppContext) {
    let (shell, cx) = hub(cx);
    let store = shell.update(cx, |shell, _| shell.store.clone());
    shell.update_in(cx, |shell, window, cx| {
        shell.open_bot_work("y".into(), window, cx)
    });
    store.update(cx, |store, cx| {
        store.bot_work = Some(flux_protocol::BotWork {
            thread_id: "y".into(),
            delegations: vec![flux_protocol::BotDelegation {
                id: "proposal-1".into(),
                source_thread_id: "y".into(),
                target_thread_id: "x".into(),
                source_name: "Origem".into(),
                target_name: "Destino".into(),
                task: "Revise o relatório.".into(),
                status: "proposed".into(),
                error: None,
                created_at: 0,
                output: None,
            }],
            ..Default::default()
        });
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("delegation-open-proposal-1").is_none());
    sent(&shell, cx);
    click(cx, "delegate-approve-proposal-1");
    let req = sent(&shell, cx)
        .into_iter()
        .find(|m| m["method"] == "acp.bot_work_action")
        .unwrap();
    assert_eq!(
        req["params"],
        json!({"action":"delegate_approve","id":"proposal-1","thread_id":"y"})
    );
    click(cx, "delegate-discard-proposal-1");
    let req = sent(&shell, cx)
        .into_iter()
        .find(|m| m["method"] == "acp.bot_work_action")
        .unwrap();
    assert_eq!(
        req["params"],
        json!({"action":"delegate_discard","id":"proposal-1","thread_id":"y"})
    );
}

#[gpui::test]
fn bot_work_disconnect_preserves_the_handoff_draft_and_allows_retry(cx: &mut gpui::TestAppContext) {
    let (shell, cx) = hub(cx);
    let store = shell.update(cx, |shell, _| shell.store.clone());
    shell.update_in(cx, |shell, window, cx| {
        shell.open_bot_chat(Some("y".into()), cx);
        shell.open_bot_work("y".into(), window, cx);
        shell
            .bot_work_panel
            .as_ref()
            .unwrap()
            .delegation_task
            .update(cx, |input, cx| input.set_value("Meu rascunho", window, cx));
    });
    click(cx, "work-kind-delegate");
    click(cx, "bot-delegate-x");
    let initial = sent(&shell, cx)
        .into_iter()
        .find(|m| m["method"] == "acp.bot_work_action")
        .unwrap();
    assert!(initial["params"]["request_key"].is_string());
    let bots = store.update(cx, |store, cx| {
        let bots = store.bot_threads.clone();
        store.disconnect_for_test(cx);
        assert!(
            store
                .bot_work_form_result
                .as_ref()
                .is_some_and(|(_, result)| result.is_err())
        );
        cx.notify();
        bots
    });
    cx.run_until_parked();
    shell.read_with(cx, |shell, cx| {
        let panel = shell.bot_work_panel.as_ref().unwrap();
        assert_eq!(
            panel.delegation_task.read(cx).value().as_str(),
            "Meu rascunho"
        );
    });
    store.update(cx, |store, cx| {
        store.connected = true;
        store.bot_threads = bots;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(
        sent(&shell, cx)
            .iter()
            .all(|m| m["method"] != "acp.bot_work_action")
    );
    click(cx, "bot-delegate-x");
    let messages = sent(&shell, cx);
    let retries: Vec<_> = messages
        .iter()
        .filter(|m| m["method"] == "acp.bot_work_action")
        .collect();
    assert_eq!(retries.len(), 1);
    assert_eq!(retries[0]["params"]["task"], "Meu rascunho");
    assert_eq!(
        retries[0]["params"]["request_key"],
        initial["params"]["request_key"]
    );
}

#[gpui::test]
fn a_comment_on_a_diff_line_goes_to_the_focused_conversation(cx: &mut gpui::TestAppContext) {
    let (shell, cx) = hub(cx);
    let store = shell.update(cx, |shell, _| shell.store.clone());
    shell.update(cx, |shell, cx| shell.open_diff_modal(None, cx));
    store.update(cx, |store, cx| {
        store.focused = Some("y".into());
        store.ws_diff_rows = crate::blocks::review::parse_unified_diff(
            "diff --git a/src/a.rs b/src/a.rs\n@@ -1,1 +7,1 @@\n+let total = 0;\n",
        )
        .into();
        cx.notify();
    });
    cx.run_until_parked();
    sent(&shell, cx);
    click(cx, "diff-line-2");
    cx.simulate_input("use i64");
    click(cx, "line-note-send");
    let prompt = sent(&shell, cx)
        .into_iter()
        .find(|m| m["method"] == "acp.prompt")
        .expect("o comentário vai ao agente");
    assert_eq!(prompt["params"]["thread_id"], "y");
    let text = prompt["params"]["text"].as_str().unwrap();
    assert!(text.contains("src/a.rs:7"), "{text}");
    assert!(text.contains("+let total = 0;"), "{text}");
    assert!(text.ends_with("use i64"), "{text}");
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(cx.debug_bounds("line-note-sent").is_some());
}

#[gpui::test]
fn a_pinned_command_is_typed_but_not_run_and_can_be_dismissed(cx: &mut gpui::TestAppContext) {
    let (shell, cx) = hub(cx);
    let store = shell.update(cx, |shell, _| shell.store.clone());
    store.update(cx, |store, cx| {
        let pin = serde_json::json!({"kind": "command", "value": "cargo test", "label": "Testes"});
        store
            .chats
            .entry("y".into())
            .or_default()
            .apply("pin", 1, &pin);
        cx.notify();
    });
    let thread_pins = |store: &crate::state::Store| store.chats["y"].pins.clone();
    let pin = store.read_with(cx, |store, _| thread_pins(store)[0].clone());
    sent(&shell, cx);
    shell.update_in(cx, |shell, window, cx| {
        shell.open_pin("y", &pin, window, cx)
    });
    let create = sent(&shell, cx)
        .into_iter()
        .find(|m| m["method"] == "terminal.create")
        .expect("o comando abre um terminal");
    assert!(create["params"].get("command").is_none(), "{create}");
    store.update(cx, |store, _| store.unpin("y", &pin.kind, &pin.value));
    assert!(
        store
            .read_with(cx, |store, _| thread_pins(store))
            .is_empty()
    );
    assert!(
        sent(&shell, cx)
            .iter()
            .any(|m| m["method"] == "acp.unpin" && m["params"]["value"] == "cargo test")
    );
}

#[gpui::test]
fn a_pending_plugin_update_is_flagged_and_can_be_applied(cx: &mut gpui::TestAppContext) {
    let (shell, cx) = hub(cx);
    let plugin: flux_protocol::PluginInfo = serde_json::from_value(serde_json::json!({
        "id": "p", "name": "P", "version": "1.0.0", "description": "", "dir": "",
        "state": "stopped", "error": null, "removable": true, "commands": [], "blocks": [],
        "pending_version": "2.0.0",
    }))
    .unwrap();
    shell.update(cx, |shell, cx| {
        shell.store.update(cx, |store, _| {
            store.plugins = vec![plugin];
        });
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("plugin-update-dot").is_some());
    cx.update(|window, cx| {
        shell.update(cx, |shell, cx| {
            shell.open_settings(cx);
            shell.set_settings_section(SettingsSection::Plugins, cx);
        });
        window.refresh();
    });
    cx.run_until_parked();
    // Resposta da verificação do GitHub, que a tela dispara ao abrir.
    shell.update(cx, |shell, cx| {
        shell.store.update(cx, |store, cx| {
            store.github_busy = false;
            cx.notify();
        });
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("plg-swap-p").is_some());
}
