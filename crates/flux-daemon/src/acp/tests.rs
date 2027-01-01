#[test]
fn a_turn_cut_by_the_history_limit_is_left_out_whole() {
    let mut events = vec![json!({"turn": 1}), json!({"turn": 2}), json!({"turn": 2})];
    super::drop_cut_turn(&mut events);
    assert_eq!(events, [json!({"turn": 2}), json!({"turn": 2})]);
    super::drop_cut_turn(&mut events);
    assert_eq!(events.len(), 2, "um turno só não some");
}

#[test]
fn flux_mcp_server_receives_the_variables_that_locate_the_daemon() {
    let env = super::flux_mcp_env(|name| (name != "XDG_CACHE_HOME").then(|| format!("/x/{name}")));
    let got: Vec<(&str, &str)> = env
        .iter()
        .map(|v| (v.name.as_str(), v.value.as_str()))
        .collect();
    assert_eq!(got[0], ("XDG_RUNTIME_DIR", "/x/XDG_RUNTIME_DIR"));
    assert_eq!(got.len(), 4);
}

#[test]
fn history_keeps_only_what_the_screen_reads_from_tool_output() {
    use serde_json::{Value, json};
    let tool = |id: u32| {
        json!({"turn": 1, "kind": "tool_call_update",
        "data": {"toolCallId": id.to_string(), "status": "completed",
            "rawInput": {"command": "é".repeat(5_000)},
            "rawOutput": {"status": "running", "model": "m", "stdout": "é".repeat(5_000)},
            "content": [
                {"content": {"text": "x".repeat(5_000)}},
                {"content": {"text": "Async agent launched successfully"}},
            ]}})
    };
    let message = json!({"turn": 1, "kind": "message", "data": {"text": "x".repeat(3_000)}});
    let size = |events: &[Value]| {
        events
            .iter()
            .map(|e| e.to_string().len() + 1)
            .sum::<usize>()
    };

    let mut events = vec![tool(1), message.clone(), tool(2)];
    super::fit_history(&mut events, usize::MAX);
    assert_eq!(events[1], message);
    let data = &events[0]["data"];
    assert_eq!(data["toolCallId"], "1");
    assert_eq!(
        data["rawOutput"],
        json!({"status": "running", "model": "m"})
    );
    assert_eq!(data["content"].as_array().unwrap().len(), 1);
    assert!(data["rawInput"]["command"].as_str().unwrap().len() < 2_000);

    super::fit_history(&mut events, 4_500);
    assert!(size(&events) <= 4_500);
    assert_eq!(events.last().unwrap()["data"]["toolCallId"], "2");
}

#[test]
fn model_list_failure_is_explained_in_plain_words() {
    let raw = "\n⚠ failed to construct executor: plan model not specified; you must specify a valid model\n";
    let shown = super::friendly_agent_text(raw);
    eprintln!("{shown}");
    assert!(shown.contains("Envie a mensagem de novo"));
    assert!(!shown.contains("plan model"));
    assert_eq!(super::friendly_agent_text("tudo certo"), "tudo certo");
}

#[test]
fn browser_command_teaches_the_agent_only_when_the_plugin_is_on() {
    let flux = Path::new("/opt/flux");
    let status = flux_protocol::OfficialPlugin {
        enabled: true,
        engine: "chrome".into(),
        ..Default::default()
    };
    assert!(!super::asks_flux_browser("abra o site no navegador"));
    assert!(super::asks_flux_browser("usa o navegador do Fluxo"));
    let on = super::expand_flux_browser("@flux-browser abra o mockup", None, flux, &status, false);
    eprintln!("{on}");
    assert!(on.contains("'/opt/flux' browser chromium open <url>"));
    assert!(on.ends_with("@flux-browser abra o mockup"));
    let off = super::expand_flux_browser("veja", Some("obscura"), flux, &status, false);
    assert!(off.contains("Configurações → Plugins") && !off.contains("browser open"));
}

#[test]
fn orchestration_prompt_points_to_the_flux_binary_that_exists() {
    let out = super::expand_flux_orchestration("@flux-orchestration crie", Path::new("/tmp/o"));
    let command = out
        .lines()
        .find(|l| l.contains("orchestrator reload"))
        .unwrap_or_default();
    eprintln!("comando de validação enviado ao agente: {command}");
    let bin = super::shell_quote(&super::resolve_flux_binary());
    assert!(
        command.contains(&format!("{bin} orchestrator reload")),
        "{command}"
    );
}

use super::*;

#[test]
fn modes_only_auto_approve_inside_the_workspace() {
    use PermissionMode::*;
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let inside = [root.join("novo.rs")];
    let outside = [PathBuf::from("/etc/passwd")];
    let escape = [root.join("../x")];

    assert!(automatic(Ask, ToolKind::Read, &inside, root));
    assert!(!automatic(Ask, ToolKind::Edit, &inside, root));
    assert!(automatic(AutoEdit, ToolKind::Edit, &inside, root));
    for paths in [&outside[..], &escape[..], &[]] {
        assert!(!automatic(AutoEdit, ToolKind::Edit, paths, root));
    }
    assert!(!automatic(AutoEdit, ToolKind::Execute, &inside, root));
    assert!(automatic(Autonomous, ToolKind::Execute, &[], root));

    std::os::unix::fs::symlink("/etc", root.join("link")).unwrap();
    assert!(!automatic(
        AutoEdit,
        ToolKind::Edit,
        &[root.join("link/passwd")],
        root
    ));
}

#[test]
fn handoff_keeps_full_short_history_and_budgets_long_history() {
    let short = vec![
        (1, "Crie a landing".into(), "Landing criada.".into()),
        (2, "Ajuste as cores".into(), "Cores ajustadas.".into()),
    ];
    let full = build_handoff(&short, "Agora revise", 4000);
    assert!(full.contains("Crie a landing"));
    assert!(full.contains("Cores ajustadas."));
    assert!(full.ends_with("Agora revise"));

    let long = vec![
        (1, "Objetivo inicial".into(), "Ok.".into()),
        (2, "x".repeat(200), "y".repeat(200)),
        (3, "Ultimo pedido".into(), "Ultima resposta".into()),
    ];
    let budgeted = build_handoff(&long, "Proximo passo", 160);
    assert!(budgeted.contains("Objetivo inicial"));
    assert!(budgeted.contains("1 earlier turns omitted"));
    assert!(budgeted.contains("Ultimo pedido"));
    assert!(budgeted.ends_with("Proximo passo"));
}

#[test]
fn plugin_command_matches_isolated_mention_and_injects_guide() {
    assert!(mentions_plugin_command("@plugin-flux cria um contador"));
    assert!(mentions_plugin_command(
        "por favor @PLUGIN-FLUX, cria um tema"
    ));
    assert!(mentions_plugin_command(
        "quero um card flutuante @plugin-flux"
    ));
    assert!(!mentions_plugin_command("@plugin cria um contador"));
    assert!(!mentions_plugin_command("contato@plugin-flux.com"));
    assert!(!mentions_plugin_command("use @plugin-flux-extra"));
    assert!(!mentions_plugin_command("/plugin-flux cria algo"));

    let dir = Path::new("/home/user/.config/flux/plugins");
    let plain = expand_flux_commands("olá agente", dir);
    assert_eq!(plain, "olá agente");

    let expanded = expand_flux_commands("@plugin-flux cria um card flutuante", dir);
    assert!(expanded.contains("/home/user/.config/flux/plugins"));
    assert!(expanded.contains("place = \"right\""));
    assert!(expanded.contains("place = \"float\""));
    assert!(expanded.ends_with("@plugin-flux cria um card flutuante"));
}

#[test]
fn plugins_dir_uses_config_parent_not_config_toml() {
    let dir = plugins_dir_from_config(Path::new("/home/user/.config/flux/config.toml"));
    assert_eq!(dir, PathBuf::from("/home/user/.config/flux/plugins"));
    assert!(dir.ends_with("plugins"));
    assert!(!dir.to_string_lossy().contains("config.toml"));
}

#[test]
fn acp_prefs_persist_permission_mode_and_provider() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE plugin_kv (
                plugin_id TEXT NOT NULL,
                key TEXT NOT NULL,
                value_json TEXT NOT NULL,
                updated_at INTEGER NOT NULL,
                PRIMARY KEY (plugin_id, key)
            );",
    )
    .unwrap();

    assert_eq!(load_pref(&db, "default_permission_mode"), None);
    save_pref(&db, "default_permission_mode", "autonomous");
    save_pref(&db, "default_provider", "codex");

    assert_eq!(
        load_pref(&db, "default_permission_mode").as_deref(),
        Some("autonomous")
    );
    assert_eq!(
        parse_permission_mode(
            load_pref(&db, "default_permission_mode")
                .as_deref()
                .unwrap()
        ),
        Some(PermissionMode::Autonomous)
    );
    assert_eq!(load_pref(&db, "default_provider").as_deref(), Some("codex"));

    save_pref(&db, "default_permission_mode", "auto_edit");
    assert_eq!(
        load_pref(&db, "default_permission_mode").as_deref(),
        Some("auto_edit")
    );
}

#[test]
fn a_model_chosen_in_one_chat_stays_out_of_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::db::open(&dir.path().join("flux.db")).unwrap();

    save_thread_config(&db, "a", "codex", "model", "gpt-neon");
    save_thread_config(&db, "a", "codex", "thought_level", "high");
    save_thread_config(&db, "a", "claude", "model", "opus");

    let a = load_thread_config(&db, "a", "codex");
    assert_eq!(a.get("model").map(String::as_str), Some("gpt-neon"));
    assert_eq!(a.get("thought_level").map(String::as_str), Some("high"));
    assert_eq!(load_thread_config(&db, "a", "claude")["model"], "opus");
    assert!(load_thread_config(&db, "b", "codex").is_empty());
}

#[test]
fn old_provider_choices_stay_only_with_the_chats_that_already_existed() {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::db::open(&dir.path().join("flux.db")).unwrap();
    db.execute_batch(
        "PRAGMA foreign_keys = OFF;
         INSERT INTO agent_threads (id, workspace_id, block_id, provider_id, created_at,
                                    updated_at)
         VALUES ('old', 'w', 'b', 'codex', 0, 0);",
    )
    .unwrap();
    save_pref(&db, "provider_config:codex", r#"{"model":"gpt-neon"}"#);

    split_provider_config(&db);

    assert_eq!(load_thread_config(&db, "old", "codex")["model"], "gpt-neon");
    assert!(load_thread_config(&db, "new", "codex").is_empty());
    assert_eq!(load_pref(&db, "provider_config:codex"), None);
}

#[test]
fn skill_frontmatter_and_at_command_translation() {
    let md = "---\nname: grill-me\ndescription: \"Entrevista rápida para plano\"\n---\n# Body";
    let cmd = parse_skill_frontmatter(md, "fallback");
    assert_eq!(cmd.name, "grill-me");
    assert_eq!(cmd.description, "Entrevista rápida para plano");
    assert_eq!(cmd.source, "skill");

    let known = vec!["grill-me".into(), "compact".into()];
    assert_eq!(
        translate_at_command("@grill-me faz o plano", &known),
        "/grill-me faz o plano"
    );
    assert_eq!(
        translate_at_command("@plugin-flux cria um painel", &known),
        "@plugin-flux cria um painel"
    );
    assert_eq!(
        translate_at_command("@desconhecido oi", &known),
        "@desconhecido oi"
    );
}

#[test]
fn extract_model_mentions_filters_known_providers_and_dedups() {
    let known = vec![
        "antigravity".to_owned(),
        "claude".to_owned(),
        "codex".to_owned(),
    ];
    let prompt = "Revise com @antigravity/gemini-helium, delegue para @claude, compare com @claude/claude-sonnet-5-6 e @antigravity/gemini-helium e @claude. Ignore @desconhecido/foo e @claude/.";
    let got = extract_model_mentions(prompt, &known);
    assert_eq!(
        got,
        vec![
            ("antigravity".to_owned(), "gemini-helium".to_owned()),
            ("claude".to_owned(), String::new()),
            ("claude".to_owned(), "claude-sonnet-5-6".to_owned()),
        ]
    );
}

#[test]
fn validates_chat_attachments_and_formats_block() {
    let dir = tempfile::tempdir().unwrap();
    let img_path = dir.path().join("print.png");
    std::fs::write(&img_path, b"fake-png").unwrap();

    let att = ChatAttachment {
        id: "att_1".into(),
        label: "Imagem 1".into(),
        kind: "image".into(),
        path: img_path.to_string_lossy().into_owned(),
        mime_type: "image/png".into(),
        size_bytes: 8,
    };
    assert!(validate_attachments(std::slice::from_ref(&att)).is_ok());

    let block = format_attachments_block(std::slice::from_ref(&att));
    assert!(block.contains("<flux_attachments>"));
    assert!(block.contains("[Imagem 1]"));
    assert!(block.contains("kind=image"));
    assert!(block.contains("mime=image/png"));
    assert!(block.contains(&att.path));

    // Limite de 10 anexos.
    let too_many: Vec<ChatAttachment> = (0..=MAX_CHAT_ATTACHMENTS)
        .map(|i| ChatAttachment {
            id: format!("att_{i}"),
            ..att.clone()
        })
        .collect();
    assert!(validate_attachments(&too_many).is_err());

    // Diretório não é arquivo regular.
    let dir_att = ChatAttachment {
        path: dir.path().to_string_lossy().into_owned(),
        ..att.clone()
    };
    assert!(validate_attachments(&[dir_att]).is_err());

    // Tamanho declarado acima de 20 MiB.
    let huge_att = ChatAttachment {
        size_bytes: MAX_CHAT_ATTACHMENT_BYTES + 1,
        ..att
    };
    assert!(validate_attachments(&[huge_att]).is_err());
}
