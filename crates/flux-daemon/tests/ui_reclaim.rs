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
