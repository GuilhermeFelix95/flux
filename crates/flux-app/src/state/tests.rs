use super::*;

#[gpui::test]
fn browser_prompt_respects_manual_close_and_explicit_engine(cx: &mut gpui::TestAppContext) {
    use gpui_kit::AppContext;
    cx.new(Store::new).update(cx, |s, _| {
        s.official = vec![OfficialPlugin {
            id: "browser".into(),
            enabled: true,
            engine: "obscura".into(),
            enabled_engines: vec!["chrome".into(), "obscura".into()],
            ..Default::default()
        }];
        s.prompt("t", "@flux-browser", &[]);
        assert!(!s.browser.open);
        s.prompt("t", "@flux-browser chromium", &[]);
        assert!(s.browser.open);
        s.close_browser();
        s.on_browser_action("click");
        s.prompt("t", "@flux-browser obscura", &[]);
        assert!(!s.browser.open);
        s.official[0].enabled_engines.pop();
        s.prompt("t", "@flux-browser", &[]);
        assert!(s.browser.open);
    });
}

#[gpui::test]
fn browser_agent_opens_only_the_enabled_live_engine(cx: &mut gpui::TestAppContext) {
    use gpui_kit::AppContext;
    let store = cx.new(Store::new);
    store.update(cx, |s, _| {
        for (engine, enabled, live) in [
            ("obscura", true, false),
            ("chrome", false, false),
            ("chrome", true, true),
        ] {
            s.official = vec![OfficialPlugin {
                id: "browser".into(),
                installed: true,
                engine: engine.into(),
                enabled,
                ..Default::default()
            }];
            s.on_message(json!({"method":"plugin.event","params":{
                "kind":"browser","data":{"action":"open"}
            }}));
            assert_eq!(s.browser.open, live);
            assert_eq!(s.browser.loading, live);
        }
        s.on_message(json!({"method":"browser.closed"}));
        assert!(!s.browser.loading);
        s.close_browser();
        assert!(!s.browser.open);
    });
}

#[test]
fn multi_pane_replaces_focused_slot_and_caps_at_four() {
    let tabs: Vec<Tab> = (1..=6)
        .map(|i| Tab {
            id: format!("t{i}"),
            title: format!("Tab {i}"),
            state: AgentState::Idle,
            workspace_id: Some(if i <= 3 { "ws-a" } else { "ws-b" }.into()),
            chat: true,
            plugin: false,
        })
        .collect();
    let ws_a: Vec<Tab> = (1..=3)
        .map(|i| Tab {
            id: format!("t{i}"),
            title: format!("Tab {i}"),
            state: AgentState::Idle,
            workspace_id: Some("ws-a".into()),
            chat: true,
            plugin: false,
        })
        .collect();
    let explicit: Vec<String> = ["t1", "t2", "t3", "t4"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let mut slots = resolve_visible_panes(&tabs, &ws_a, &explicit, Some("t1"), 4);
    // Aceita painéis de projetos diferentes simultaneamente quando já estão nos slots (3 de ws-a + 1 de ws-b).
    assert_eq!(slots, vec!["t1", "t2", "t3", "t4"]);

    // Focado no 3º painel ("t3") e clica na aba "t6" (de ws-b): só o 3º painel troca.
    replace_focused_slot(&mut slots, Some("t3"), "t6");
    assert_eq!(slots, vec!["t1", "t2", "t6", "t4"]);

    // Reduzir para 2 painéis mantém os 2 primeiros slots.
    let two = resolve_visible_panes(&tabs, &ws_a, &slots, Some("t6"), 2);
    assert_eq!(two, vec!["t1", "t2"]);
}

#[test]
fn switching_to_empty_workspace_does_not_leak_other_project_tabs() {
    let tab_a = Tab {
        id: "tab-a".into(),
        title: "Conversa A".into(),
        state: AgentState::Idle,
        workspace_id: Some("ws-a".into()),
        chat: true,
        plugin: false,
    };
    let tab_c = Tab {
        id: "tab-c".into(),
        title: "Conversa C".into(),
        state: AgentState::Idle,
        workspace_id: Some("ws-c".into()),
        chat: true,
        plugin: false,
    };
    let all_tabs = vec![tab_a, tab_c];
    let ws_b_tabs: Vec<Tab> = Vec::new();
    let pane_slots = vec!["tab-a".to_owned()];

    // 1 painel no workspace vazio não pode vazar aba de outro projeto.
    let single = resolve_visible_panes(&all_tabs, &ws_b_tabs, &pane_slots, None, 1);
    assert!(single.is_empty(), "esperado vazio, veio: {single:?}");

    // Split (target = 2) preserva tab-a colocada explicitamente no slot,
    // mas não puxa tab-c aleatória de all_tabs.
    let split = resolve_visible_panes(&all_tabs, &ws_b_tabs, &pane_slots, None, 2);
    assert_eq!(split, vec!["tab-a"]);
}

#[test]
fn swap_pane_slots_exchanges_positions() {
    let mut slots = vec!["t1".into(), "t2".into(), "t3".into()];
    assert!(swap_slots(&mut slots, 0, 2));
    assert_eq!(slots, vec!["t3", "t2", "t1"]);
    // Índices iguais ou fora do limite não alteram.
    assert!(!swap_slots(&mut slots, 1, 1));
    assert!(!swap_slots(&mut slots, 0, 5));
    assert_eq!(slots, vec!["t3", "t2", "t1"]);
}

#[test]
fn assign_tab_to_pane_handles_new_and_visible_tabs() {
    let mut slots = vec!["t1".into(), "t2".into(), "t3".into()];
    // Aba nova substitui o slot alvo.
    assert!(assign_slot(&mut slots, "t4", 1));
    assert_eq!(slots, vec!["t1", "t4", "t3"]);
    // Aba já visível troca de posição com o slot alvo.
    assert!(assign_slot(&mut slots, "t3", 0));
    assert_eq!(slots, vec!["t3", "t4", "t1"]);
    // Índice fora do limite falha sem alterar.
    assert!(!assign_slot(&mut slots, "t5", 9));
    assert_eq!(slots, vec!["t3", "t4", "t1"]);
}

#[test]
fn close_pane_slot_decrements_and_adjusts_focus() {
    let mut slots = vec!["t1".into(), "t2".into(), "t3".into()];
    // Fecha o painel focado ("t2" no índice 1): reduz para 2 e foca o vizinho ("t3").
    let (count, focus) = remove_slot(&mut slots, 3, Some("t2"), 1);
    assert_eq!(count, 2);
    assert_eq!(slots, vec!["t1", "t3"]);
    assert_eq!(focus.as_deref(), Some("t3"));

    // Fecha um painel não focado ("t1" no índice 0): mantém foco em "t3".
    let (count, focus) = remove_slot(&mut slots, count, focus.as_deref(), 0);
    assert_eq!(count, 1);
    assert_eq!(slots, vec!["t3"]);
    assert_eq!(focus.as_deref(), Some("t3"));
}

#[test]
fn format_shortcut_label_capitalizes_parts() {
    assert_eq!(format_shortcut_label("ctrl+alt+p"), "Ctrl+Alt+P");
    assert_eq!(format_shortcut_label("ctrl+shift+g"), "Ctrl+Shift+G");
    assert_eq!(format_shortcut_label("alt+1"), "Alt+1");
    assert_eq!(format_shortcut_label("ctrl+\\"), "Ctrl+\\");
}

#[test]
fn active_keybindings_excludes_disabled_and_conflicted() {
    use flux_protocol::KeybindingConflict;
    let plugins = vec![
        PluginInfo {
            id: "p1".into(),
            name: "P1".into(),
            version: "0.1.0".into(),
            description: String::new(),
            dir: String::new(),
            state: PluginState::Running,
            error: None,
            removable: false,
            commands: Vec::new(),
            blocks: Vec::new(),
            themes: Vec::new(),
            slots: Vec::new(),
            events: Vec::new(),
            keybindings: vec![
                PluginKeybindingSpec {
                    keys: "ctrl+k".into(),
                    command: Some("c1".into()),
                    block: None,
                },
                PluginKeybindingSpec {
                    keys: "ctrl+alt+p".into(),
                    command: Some("c2".into()),
                    block: None,
                },
            ],
            keybinding_conflicts: vec![KeybindingConflict {
                keys: "ctrl+k".into(),
                reason: "reservado pelo Flux".into(),
            }],
            status_items: Vec::new(),
            pending_version: None,
            previous_version: None,
            warnings: Vec::new(),
            instructions: false,
        },
        PluginInfo {
            id: "p2".into(),
            name: "P2".into(),
            version: "0.1.0".into(),
            description: String::new(),
            dir: String::new(),
            state: PluginState::Disabled,
            error: None,
            removable: false,
            commands: Vec::new(),
            blocks: Vec::new(),
            themes: Vec::new(),
            slots: Vec::new(),
            events: Vec::new(),
            keybindings: vec![PluginKeybindingSpec {
                keys: "ctrl+alt+x".into(),
                command: Some("c3".into()),
                block: None,
            }],
            keybinding_conflicts: Vec::new(),
            status_items: Vec::new(),
            pending_version: None,
            previous_version: None,
            warnings: Vec::new(),
            instructions: false,
        },
    ];
    let active = active_keybindings_from(&plugins);
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].0, "p1");
    assert_eq!(active[0].1.keys, "ctrl+alt+p");
}

#[gpui_kit::test]
fn editor_handles_offline_unpriv_disconnect_stale_reads_deser_and_close_save(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::AppContext;
    let store = cx.new(Store::new);

    // 1) Offline e não autenticado recusam salvar sem travar `saving`.
    store.update(cx, |s, _| {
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
        s.selected_files.insert("ws1".into(), "a.txt".into());
        s.ws_file_ws = Some("ws1".into());
        s.ws_file = Some(Arc::new(FileContent {
            path: "a.txt".into(),
            content: "v1\n".into(),
            truncated: false,
            binary: false,
            utf8_valid: true,
            version: Some("h1".into()),
            readonly_reason: None,
        }));
        s.update_draft("ws1", "a.txt", "novo\n".into());
        assert!(s.save_draft("ws1", "a.txt").is_none());
        let d = s.draft_for("ws1", "a.txt").unwrap();
        assert!(!d.saving);
        assert!(d.error.as_deref().unwrap_or("").contains("Sem conexão"));

        s.connected = true;
        s.ui_privileged = false;
        assert!(s.save_draft("ws1", "a.txt").is_none());
        let d = s.draft_for("ws1", "a.txt").unwrap();
        assert!(!d.saving);
        assert!(d.error.as_deref().unwrap_or("").contains("canal privado"));
    });

    // 2) Desconexão limpa `saving`/`close_pending`/`closing_save_ids` preservando rascunho.
    store.update(cx, |s, cx| {
        s.ui_privileged = true;
        assert!(!s.begin_close_save());
        assert!(s.close_pending);
        assert!(s.draft_for("ws1", "a.txt").unwrap().saving);
        s.on_event(Event::Disconnected(Some("queda".into())), cx);
        assert!(!s.close_pending);
        assert!(s.closing_save_ids.is_empty());
        let d = s.draft_for("ws1", "a.txt").unwrap();
        assert!(!d.saving);
        assert!(d.save_id.is_none());
        assert_eq!(d.content, "novo\n");
        assert!(d.error.as_deref().unwrap_or("").contains("Desconectado"));
    });

    // 3) Erro de desserialização em `WsFileWrite` libera `saving` e aborta fechamento.
    store.update(cx, |s, _| {
        s.connected = true;
        s.ui_privileged = true;
        assert!(!s.begin_close_save());
        let req_id = s.next_id;
        s.on_message(json!({"jsonrpc": "2.0", "id": req_id, "result": {"inesperado": true}}));
        assert!(!s.close_pending);
        assert!(s.close_focus_target.is_some());
        let d = s.draft_for("ws1", "a.txt").unwrap();
        assert!(!d.saving);
        assert!(
            d.error
                .as_deref()
                .unwrap_or("")
                .contains("Resposta inválida")
        );
    });

    // 4) `file_read` obsoleto após escrita NÃO marca falso conflito.
    store.update(cx, |s, _| {
        s.close_focus_target = None;
        let stale_seq = s.alloc_file_seq();
        s.next_id += 1;
        let stale_id = s.next_id;
        s.pending.insert(
            stale_id,
            Request::WsFile("ws1".into(), "a.txt".into(), stale_seq),
        );
        let save_id = s.save_draft("ws1", "a.txt").unwrap();
        s.apply_file_write_result(
            "ws1".into(),
            "a.txt".into(),
            "a.txt".into(),
            save_id,
            false,
            FileWriteResult::Saved {
                path: "a.txt".into(),
                version: "h2".into(),
            },
        );
        s.update_draft("ws1", "a.txt", "mais-uma\n".into());
        s.on_message(json!({
            "jsonrpc": "2.0",
            "id": stale_id,
            "result": {
                "path": "a.txt",
                "content": "v1\n",
                "truncated": false,
                "binary": false,
                "utf8_valid": true,
                "version": "h1"
            }
        }));
        assert_eq!(
            s.draft_for("ws1", "a.txt").unwrap().status,
            DraftStatus::Unsaved
        );
    });

    // 5) `begin_close_save` rastreia save já em voo e expõe erro síncrono em outro rascunho.
    store.update(cx, |s, _| {
        let in_flight = s.save_draft("ws1", "a.txt").unwrap();
        assert!(!s.begin_close_save());
        assert!(s.close_pending);
        assert!(s.closing_save_ids.contains(&in_flight));

        // Adiciona segundo rascunho > 512 KiB (erro síncrono).
        s.ws_file = Some(Arc::new(FileContent {
            path: "b.txt".into(),
            content: "ok\n".into(),
            truncated: false,
            binary: false,
            utf8_valid: true,
            version: Some("hb1".into()),
            readonly_reason: None,
        }));
        s.update_draft("ws1", "b.txt", "x".repeat(MAX_EDITOR_FILE_BYTES + 1));
        assert!(!s.begin_close_save());
        assert!(!s.close_pending);
        assert_eq!(s.close_focus_target, Some(("ws1".into(), "b.txt".into())));
        assert!(
            s.draft_for("ws1", "b.txt")
                .unwrap()
                .error
                .as_deref()
                .unwrap_or("")
                .contains("512 KiB")
        );
    });

    // 6) Remover workspace com rascunhos é recusado sem perder rascunhos.
    store.update(cx, |s, cx| {
        s.error = None;
        s.remove_workspace("ws1".into(), true, cx);
        assert!(s.error.as_deref().unwrap_or("").contains("rascunhos"));
        assert!(s.workspaces.iter().any(|w| w.id == "ws1"));
        assert!(s.workspace_has_drafts("ws1"));
    });

    // 7) `refresh_review` / `Request::Reverted` relê arquivo ativo e sinaliza conflito se mudou.
    store.update(cx, |s, _| {
        s.selected_files.insert("ws1".into(), "a.txt".into());
        let _ = s.take_sent_messages();
        s.next_id += 1;
        let rev_id = s.next_id;
        s.pending.insert(rev_id, Request::Reverted);
        s.on_message(json!({"jsonrpc": "2.0", "id": rev_id, "result": {}}));
        let sent = s.take_sent_messages();
        let read_req = sent
            .iter()
            .find(|m| m["method"] == "workspace.file_read" && m["params"]["path"] == "a.txt")
            .expect("rollback deveria disparar workspace.file_read do arquivo ativo");
        let read_id = read_req["id"].as_u64().unwrap();
        s.on_message(json!({
            "jsonrpc": "2.0",
            "id": read_id,
            "result": {
                "path": "a.txt",
                "content": "rollback-disk\n",
                "truncated": false,
                "binary": false,
                "utf8_valid": true,
                "version": "h-rollback"
            }
        }));
        assert_eq!(
            s.draft_for("ws1", "a.txt").unwrap().status,
            DraftStatus::Conflict
        );
    });
}

#[gpui::test]
fn choosing_a_branch_moves_the_empty_chat(cx: &mut gpui::TestAppContext) {
    use gpui_kit::AppContext as _;
    let store = cx.new(Store::new);
    store.update(cx, |s, _| {
        s.connected = true;
        s.branches.insert("p".into(), vec![("feat/x".into(), None)]);
        s.take_sent_messages();
        s.set_thread_branch("t1", Some("feat/x".into()));
        s.set_thread_branch("t1", None);
        let sent = s.take_sent_messages();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0]["method"], "acp.thread_set_branch");
        assert_eq!(sent[0]["params"]["thread_id"], "t1");
        assert_eq!(sent[0]["params"]["branch"], "feat/x");
        assert!(sent[1]["params"]["branch"].is_null());
    });
}

#[gpui::test]
fn a_bot_state_change_reaches_the_bot_list(cx: &mut gpui::TestAppContext) {
    use gpui_kit::AppContext as _;
    let store = cx.new(Store::new);
    store.update(cx, |s, _| {
        let bot = Thread {
            id: "bot".into(),
            workspace_id: "main".into(),
            provider_id: "mock".into(),
            title: "Triagem".into(),
            mode: "ask".into(),
            state: AgentState::WaitingApproval,
        };
        s.threads = vec![bot.clone()];
        s.bot_threads = vec![bot];
        s.on_agent_event(json!({
            "thread_id": "bot", "kind": "state", "data": {"state": "idle"}
        }));
        assert_eq!(s.bot_threads[0].state, AgentState::Idle);
        assert_eq!(s.threads[0].state, AgentState::Idle);
        // O fim da rodada de um bot também marca a piscada.
        for state in ["working", "done"] {
            s.on_agent_event(json!({
                "thread_id": "bot", "kind": "state", "data": {"state": state}
            }));
        }
        assert!(s.finished_at.contains_key("bot"));
    });
}

#[gpui::test]
fn a_new_branch_is_one_more_conversation_of_the_same_project(cx: &mut gpui::TestAppContext) {
    use gpui_kit::AppContext as _;
    let store = cx.new(Store::new);
    store.update(cx, |s, _| {
        s.connected = true;
        let place = |id: &str, worktree| Workspace {
            id: id.into(),
            project_id: "p".into(),
            name: id.into(),
            branch: Some(id.into()),
            path: format!("/tmp/{id}"),
            is_worktree: worktree,
        };
        let thread = |id: &str, ws: &str| Thread {
            id: id.into(),
            workspace_id: ws.into(),
            provider_id: "mock".into(),
            title: id.into(),
            mode: "ask".into(),
            state: AgentState::Idle,
        };
        s.workspaces = vec![place("main", false), place("feat", true)];
        s.threads = vec![thread("a", "main"), thread("b", "feat")];
        for ws in ["main", "feat"] {
            s.workspace = Some(ws.into());
            let ids: Vec<_> = s.tabs().into_iter().map(|t| t.id).collect();
            assert_eq!(ids, ["a", "b"], "{ws}");
        }
    });
}

#[gpui::test]
fn git_ci_fix_validates_the_checkout_and_sends_to_the_original_thread(
    cx: &mut gpui::TestAppContext,
) {
    use gpui_kit::AppContext as _;
    let store = cx.new(Store::new);
    store.update(cx, |s, _| {
        s.connected = true;
        s.ui_privileged = true;
        s.workspace = Some("ws-ci".into());
        let thread = Thread {
            id: "thr-ci".into(),
            workspace_id: "ws-ci".into(),
            provider_id: "mock".into(),
            title: "CI".into(),
            mode: "ask".into(),
            state: AgentState::Idle,
        };
        s.threads.push(thread.clone());
        let panel = s.git.entry("ws-ci".into()).or_default();
        panel.flow = Some(
            serde_json::from_value(json!({
                "branch": "feature", "default_branch": "main", "head": "outdated",
                "has_remote": true, "github": true, "published": true, "staged": 0,
                "unpushed": 0, "ahead": 1,
                "pr": {"number":7,"url":"https://github.com/o/r/pull/7","state":"OPEN",
                    "head":"abc","base":"main","checks_failed":1,"checks_pending":0}
            }))
            .unwrap(),
        );
        s.take_sent_messages();
        s.request_git_ci_fix(&thread);
        assert!(s.take_sent_messages().is_empty());

        s.git.get_mut("ws-ci").unwrap().flow.as_mut().unwrap().head = Some("abc".into());
        s.request_git_ci_fix(&thread);
        let sent = s.take_sent_messages();
        let request = sent
            .iter()
            .find(|m| m["method"] == "workspace.git_ci_prompt")
            .unwrap();
        assert_eq!(
            request["params"],
            json!({
                "workspace_id":"ws-ci", "number":7, "branch":"feature", "head":"abc",
            })
        );
        s.workspace = Some("another".into());
        s.on_message(json!({"id":request["id"],"result":{"prompt":"Corrija o audit do PR #7."}}));
        let sent = s.take_sent_messages();
        let prompt = sent.iter().find(|m| m["method"] == "acp.prompt").unwrap();
        assert_eq!(prompt["params"]["thread_id"], "thr-ci");
        assert_eq!(prompt["params"]["text"], "Corrija o audit do PR #7.");
    });
}

#[gpui::test]
fn attention_recovers_questions_missed_before_chat_subscription(cx: &mut gpui::TestAppContext) {
    use gpui_kit::AppContext as _;
    let store = cx.new(Store::new);
    store.update(cx, |s, _| {
            let attention = |items| json!({
                "method": "attention.changed",
                "params": {"items": items},
            });
            let question = AttentionItem::new(AttentionKind::Question, "q1", "thr_flux");
            let _ = s.take_sent_messages();

            // O daemon publica Atenção mesmo sem assinatura de acp.event na conversa.
            s.on_message(attention(vec![question.clone()]));
            let sent = s.take_sent_messages();
            let request = sent.iter().find(|m| m["method"] == "acp.pending_questions")
                .expect("Atenção deve recuperar o seletor sem depender de question_opened");
            s.on_message(json!({
                "id": request["id"],
                "result": [{
                    "thread_id": "thr_flux",
                    "request_id": "q1",
                    "questions": [{"question": "Onde abrir?", "options": ["Janela", "Painel"], "multi_select": false}],
                }],
            }));
            assert_eq!(s.pending_questions["thr_flux"].request_id, "q1");

            s.on_message(attention(vec![question, AttentionItem::new(
                AttentionKind::Failure, "f1", "thr_other",
            )]));
            assert!(s.take_sent_messages().is_empty());

            s.on_message(attention(vec![]));
            let sent = s.take_sent_messages();
            assert_eq!(sent[0]["method"], "acp.pending_questions");
            s.on_message(json!({"id": sent[0]["id"], "result": []}));
            assert!(s.pending_questions.is_empty());
        });
}

#[gpui::test]
fn assistant_memory_respects_ui_privilege_disconnect_and_late_threads(
    cx: &mut gpui::TestAppContext,
) {
    use gpui_kit::AppContext as _;
    let store = cx.new(Store::new);
    store.update(cx, |s, cx| {
        s.connected = true;
        s.ui_privileged = false;
        s.assistant_open = true;
        s.assistant_thread_id = Some("thr_flux".into());
        s.memories.push(MemoryEntry {
            id: "m1".into(),
            scope: MemoryScope::Global,
            project_id: None,
            content: "Privado".into(),
            confirmed: true,
            created_at: 1,
            updated_at: 1,
        });
        s.memory_error = Some("erro anterior".into());

        let _ = s.take_sent_messages();
        s.ui_privileged = true;
        s.prompt("thr_flux", "oi", &[]);
        let sent = s.take_sent_messages();
        assert_eq!(sent[0]["params"]["include_memory"], false);

        // 1) Sem ui_privileged, prompt do assistente não envia include_memory=true.
        s.set_memory_enabled(true, cx);
        s.ui_privileged = false;
        s.prompt("thr_flux", "oi", &[]);
        let sent = s.take_sent_messages();
        assert_eq!(sent[0]["method"], "acp.prompt");
        assert_eq!(sent[0]["params"]["include_memory"], false);
        assert_eq!(sent[0]["params"]["memory_explicit_projects_only"], true);

        // 2) Com ui_privileged, envia include_memory=true apenas para o assistente.
        s.ui_privileged = true;
        s.prompt("thr_flux", "oi", &[]);
        let sent = s.take_sent_messages();
        assert_eq!(sent[0]["params"]["include_memory"], true);
        assert_eq!(sent[0]["params"]["memory_explicit_projects_only"], true);
        s.prompt("thr_normal", "oi", &[]);
        let sent = s.take_sent_messages();
        assert_eq!(sent[0]["params"]["include_memory"], false);
        assert_eq!(sent[0]["params"]["memory_explicit_projects_only"], false);

        s.set_memory_enabled(false, cx);
        s.prompt("thr_flux", "oi", &[]);
        let sent = s.take_sent_messages();
        assert_eq!(sent[0]["params"]["include_memory"], false);
        assert_eq!(s.memories.len(), 1);

        // 3) Desconexão limpa memórias e erro de memória.
        s.on_event(Event::Disconnected(Some("caiu".into())), cx);
        assert!(s.memories.is_empty());
        assert!(s.memory_error.is_none());
        assert!(s.chats.is_empty());

        // 3b) Abrir assistente offline não insere Chat stub nem dispara RPC.
        s.threads = vec![Thread {
            id: "thr_flux".into(),
            workspace_id: "ws_host".into(),
            provider_id: "mock".into(),
            title: "Flux".into(),
            mode: "ask".into(),
            state: AgentState::Idle,
        }];
        let _ = s.take_sent_messages();
        assert!(!s.ensure_assistant_loaded());
        assert!(s.chats.is_empty());
        assert!(s.take_sent_messages().is_empty());

        // 4) Reconexão + Request::Threads com lista JÁ populada/inalterada ainda carrega história do assistente.
        s.connected = true;
        s.ui_privileged = true;
        s.workspace = Some("ws_other".into());
        let _ = s.take_sent_messages();
        s.next_id += 1;
        let req_id = s.next_id;
        s.pending.insert(req_id, Request::Threads);
        let handled = s.on_message(json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": [{
                "id": "thr_flux",
                "workspace_id": "ws_host",
                "provider_id": "mock",
                "title": "Flux",
                "mode": "ask",
                "state": "idle"
            }]
        }));
        assert!(
            handled,
            "Request::Threads deve sinalizar atualização quando carregar assistente"
        );
        let sent = s.take_sent_messages();
        assert!(
            sent.iter()
                .any(|m| m["method"] == "acp.thread_history"
                    && m["params"]["thread_id"] == "thr_flux"),
            "deveria carregar história do assistente ao receber threads: {sent:?}"
        );
    });
}

#[gpui::test]
fn only_a_finished_round_blinks_and_only_once(cx: &mut gpui::TestAppContext) {
    use crate::components::{FINISH_BLINK_MS, state_glyph};
    use gpui_kit::AppContext as _;
    use std::time::{Duration, Instant};
    let store = cx.new(Store::new);
    store.update(cx, |s, _| {
        s.threads = vec![Thread {
            id: "t1".into(),
            workspace_id: "main".into(),
            provider_id: "mock".into(),
            title: "Conversa".into(),
            mode: "ask".into(),
            state: AgentState::Idle,
        }];
        let event =
            |state: &str| json!({"thread_id": "t1", "kind": "state", "data": {"state": state}});
        // Um `done` repetido ou recebido parado não pisca.
        s.on_agent_event(event("done"));
        assert!(s.finished_at.is_empty());
        s.on_agent_event(event("working"));
        s.on_agent_event(event("done"));
        let at = s.finished_at["t1"];
        s.on_agent_event(event("done"));
        assert_eq!(s.finished_at["t1"], at);

        let theme = crate::theme::DARK;
        let glyph = |state, finished| state_glyph(theme, "t1", state, finished).is_some();
        assert!(glyph(AgentState::Working, None));
        assert!(glyph(AgentState::Done, Some(Instant::now())));
        let old = Instant::now() - Duration::from_millis(FINISH_BLINK_MS);
        assert!(!glyph(AgentState::Done, Some(old)));
        assert!(!glyph(AgentState::Done, None));
        assert!(!glyph(AgentState::Idle, None));
    });
}

#[gpui::test]
fn the_setup_command_runs_once_in_a_terminal_of_the_new_worktree(cx: &mut gpui::TestAppContext) {
    use gpui_kit::AppContext as _;
    let store = cx.new(Store::new);
    store.update(cx, |s, _| {
        s.connected = true;
        s.take_sent_messages();
        s.run_setup("ws_nova", "npm ci");
        let sent = s.take_sent_messages();
        assert_eq!(sent[0]["method"], "terminal.create");
        assert_eq!(sent[0]["params"]["workspace_id"], "ws_nova");
        let command = sent[0]["params"]["command"].as_array().unwrap();
        assert_eq!(command.last().unwrap(), "npm ci");
    });
}

#[gpui::test]
fn the_panel_follows_the_folder_of_the_focused_conversation(cx: &mut gpui::TestAppContext) {
    use gpui_kit::AppContext as _;
    let store = cx.new(Store::new);
    store.update(cx, |s, _| {
        s.connected = true;
        s.focused = Some("t1".into());
        s.ws_status = std::sync::Arc::new(flux_protocol::WorkspaceStatus {
            agent: Some(flux_protocol::AgentPlace {
                thread_id: "t1".into(),
                path: "/tmp/outra".into(),
                branch: "feat/x".into(),
            }),
            ..Default::default()
        });
        assert_eq!(s.panel_params("w1")["dir"], "/tmp/outra");
        // Outra conversa da mesma pasta não herda a worktree da anterior.
        s.focused = Some("t2".into());
        assert!(s.panel_params("w1")["dir"].is_null());
        s.take_sent_messages();
        s.workspace = Some("w1".into());
        s.set_review_branch(true);
        let sent = s.take_sent_messages();
        let status = sent.iter().find(|m| m["method"] == "workspace.status");
        assert_eq!(status.unwrap()["params"]["scope"], "branch");
        let diff = sent.iter().find(|m| m["method"] == "workspace.diff");
        assert_eq!(diff.unwrap()["params"]["scope"], "branch");
    });
}

#[gpui::test]
fn switching_chats_drops_the_previous_error(cx: &mut gpui::TestAppContext) {
    use gpui_kit::AppContext as _;
    let store = cx.new(Store::new);
    store.update(cx, |s, cx| {
        s.error = Some("git: error: local changes would be overwritten".into());
        let tab = Tab {
            id: "t2".into(),
            title: "outra".into(),
            state: flux_protocol::AgentState::Idle,
            workspace_id: None,
            chat: true,
            plugin: false,
        };
        s.focus_tab(tab, cx);
        assert_eq!(s.error, None);
    });
}

#[gpui::test]
fn reload_rereads_the_config_and_then_fetches_everything(cx: &mut gpui::TestAppContext) {
    use gpui_kit::AppContext as _;
    let store = cx.new(Store::new);
    store.update(cx, |s, _| {
        s.connected = true;
        s.error = Some("velho".into());
        s.take_sent_messages();
        s.reload();
        assert_eq!(s.error, None);
        let sent = s.take_sent_messages();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["method"], "daemon.reload_config");
    });
}
