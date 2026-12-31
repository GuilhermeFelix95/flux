//! A interface reaberta com o daemon ocupado retoma o canal privado; outro processo não.
#![cfg(target_os = "linux")]

use std::{fs, path::Path, process::Command, time::Duration};

use flux_client::Client;
use serde_json::json;

const ROLE: &str = "FLUX_TEST_RECLAIM";

fn open(daemon: &Path) -> (Client, bool) {
    Client::connect_as_ui_with_binary(daemon, Duration::from_secs(10)).unwrap()
}

/// Corpo executado pela cópia deste teste chamada `flux-app` (ou `intruso`).
fn act(role: &str, daemon: &Path) {
    let (mut ui, privileged) = open(daemon);
    match role {
        // Deixa um terminal aberto para o daemon ficar ocupado e "fecha a janela".
        "first" => {
            assert!(privileged);
            ui.call("terminal.create", json!({"cols": 80, "rows": 24}))
                .unwrap();
        }
        "reopen" => {
            assert!(privileged, "o app reaberto deve retomar o canal");
            let status = ui.call("daemon.status", json!({})).unwrap();
            assert_eq!(status["ui_channel"], true);
            assert_eq!(status["terminals"], 1, "o trabalho em curso continua");
            ui.call("memory.list", json!({})).unwrap();
            let (_second, privileged) = open(daemon);
            assert!(!privileged, "só uma interface por vez");
        }
        "denied" => {
            assert!(!privileged);
            assert!(ui.call("memory.list", json!({})).is_err());
        }
        "stop" => {
            ui.call("daemon.shutdown", json!({})).unwrap();
        }
        other => panic!("{other}"),
    }
}

#[test]
fn reopened_app_reclaims_the_private_channel_of_a_busy_daemon() {
    if let Ok(role) = std::env::var(ROLE) {
        let daemon = std::env::current_exe()
            .unwrap()
            .with_file_name("flux-daemon");
        return act(&role, &daemon);
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let me = std::env::current_exe().unwrap();
    fs::copy(env!("CARGO_BIN_EXE_flux-daemon"), root.join("flux-daemon")).unwrap();
    fs::copy(&me, root.join("flux-app")).unwrap();
    fs::copy(&me, root.join("intruso")).unwrap();
    let run = |bin: &str, role: &str, preload: bool| {
        let mut command = Command::new(root.join(bin));
        command
            .args(["--exact", "--nocapture"])
            .arg("reopened_app_reclaims_the_private_channel_of_a_busy_daemon")
            .env(ROLE, role)
            .env("HOME", &root)
            .env("SHELL", "/bin/sh")
            .env("XDG_RUNTIME_DIR", root.join("r"))
            .env("XDG_CONFIG_HOME", root.join("c"))
            .env("XDG_DATA_HOME", root.join("d"))
            .env("XDG_STATE_HOME", root.join("s"));
        if preload {
            command.env("LD_PRELOAD", "");
        }
        command.status().unwrap().success()
    };
    let results = [
        ("first", run("flux-app", "first", false)),
        ("outro binário", run("intruso", "denied", false)),
        ("LD_PRELOAD", run("flux-app", "denied", true)),
        ("reopen", run("flux-app", "reopen", false)),
        // O canal volta a ficar livre a cada fechamento.
        ("reopen de novo", run("flux-app", "reopen", false)),
    ];
    let stopped = run("intruso", "stop", false);
    for (step, ok) in results {
        assert!(ok, "falhou: {step}");
    }
    assert!(stopped);
}

/// Corpo do cenário com agente: a janela fecha com o turno parado num pedido de permissão.
fn act_with_agent(role: &str, daemon: &Path) {
    let (mut ui, privileged) = open(daemon);
    let repo = daemon.with_file_name("repo");
    match role {
        "first" => {
            assert!(privileged);
            ui.call("project.add", json!({"path": repo})).unwrap();
            let workspace = ui.call("workspace.list", json!({})).unwrap()[0]["id"].clone();
            let thread = ui
                .call(
                    "acp.thread_create",
                    json!({"workspace_id": workspace, "provider_id": "mock", "mode": "ask"}),
                )
                .unwrap()["id"]
                .clone();
            ui.call("acp.thread_history", json!({"thread_id": thread}))
                .unwrap();
            ui.call(
                "acp.prompt",
                json!({"thread_id": thread, "text": "rode os testes"}),
            )
            .unwrap();
            next_event(&mut ui, "permission_requested");
            fs::write(
                daemon.with_file_name("thread"),
                thread.as_str().unwrap().as_bytes(),
            )
            .unwrap();
        }
        "reopen" => {
            assert!(privileged, "o app reaberto deve retomar o canal");
            let thread = fs::read_to_string(daemon.with_file_name("thread")).unwrap();
            let history = ui
                .call("acp.thread_history", json!({"thread_id": thread}))
                .unwrap();
            let request = history["pending"][0]["request_id"].clone();
            assert!(request.is_u64(), "o pedido pendente volta: {history}");
            ui.call(
                "acp.resolve_permission",
                json!({"thread_id": thread, "request_id": request, "decision": "approve_once"}),
            )
            .unwrap();
            let finished = next_event(&mut ui, "turn_finished");
            assert_eq!(finished["data"]["status"], "completed", "{finished}");
            ui.call("daemon.shutdown", json!({})).unwrap();
        }
        other => panic!("{other}"),
    }
}

fn next_event(ui: &mut Client, kind: &str) -> serde_json::Value {
    ui.stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    loop {
        let raw = flux_protocol::read_frame(&mut ui.stream).expect(kind);
        let message: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        if message["params"]["kind"] == kind {
            return message["params"].clone();
        }
    }
}

#[test]
fn reopened_app_resumes_an_agent_waiting_for_permission() {
    const NAME: &str = "reopened_app_resumes_an_agent_waiting_for_permission";
    if let Ok(role) = std::env::var(ROLE) {
        let daemon = std::env::current_exe()
            .unwrap()
            .with_file_name("flux-daemon");
        return act_with_agent(&role, &daemon);
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let daemon = Path::new(env!("CARGO_BIN_EXE_flux-daemon"));
    let mock = daemon.with_file_name("examples").join("mock_agent");
    fs::copy(daemon, root.join("flux-daemon")).unwrap();
    fs::copy(std::env::current_exe().unwrap(), root.join("flux-app")).unwrap();
    fs::create_dir_all(root.join("c/flux")).unwrap();
    fs::write(
        root.join("c/flux/config.toml"),
        format!("[acp.providers.mock]\ncommand = [{mock:?}]\n"),
    )
    .unwrap();
    fs::create_dir(root.join("repo")).unwrap();
    let git = Command::new("git")
        .current_dir(root.join("repo"))
        .args(["init", "-q"])
        .status()
        .unwrap();
    assert!(git.success());
    let run = |role: &str| {
        Command::new(root.join("flux-app"))
            .args(["--exact", "--nocapture", NAME])
            .env(ROLE, role)
            .env("HOME", &root)
            .env("SHELL", "/bin/sh")
            .env("XDG_RUNTIME_DIR", root.join("r"))
            .env("XDG_CONFIG_HOME", root.join("c"))
            .env("XDG_DATA_HOME", root.join("d"))
            .env("XDG_STATE_HOME", root.join("s"))
            .status()
            .unwrap()
            .success()
    };
    let first = run("first");
    let reopen = first && run("reopen");
    if !reopen {
        // Não deixa o daemon do teste vivo após a falha.
        let _ = Command::new("pkill")
            .arg("-f")
            .arg(root.join("flux-daemon"))
            .status();
    }
    assert!(first, "falhou: abrir o agente");
    assert!(reopen, "falhou: retomar o agente");
}
