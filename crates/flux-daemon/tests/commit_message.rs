//! A mensagem de commit sai de uma sessão descartável: nada entra na conversa,
//! e o pedido de permissão do agente não fica esperando ninguém.

use std::{fs, path::Path, process::Command, time::Duration};

use flux_client::Client;
use serde_json::json;

#[test]
fn commit_message_runs_in_background_and_stays_out_of_the_chat() {
    let dir = tempfile::tempdir().unwrap();
    let [runtime, config, data, repo] =
        ["runtime", "config", "data", "repo"].map(|name| dir.path().join(name));
    for path in [&runtime, &config.join("flux"), &data, &repo] {
        fs::create_dir_all(path).unwrap();
    }
    let init = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["init", "--quiet"])
        .status();
    assert!(init.unwrap().success());
    fs::write(repo.join("note.txt"), "novo\n").unwrap();
    // O agente falso sem argumentos pede permissão antes de responder.
    let mock = Path::new(env!("CARGO_BIN_EXE_flux-daemon"))
        .parent()
        .unwrap()
        .join("examples/mock_agent");
    fs::write(
        config.join("flux/config.toml"),
        format!("[acp.providers.mock]\ncommand = [{mock:?}]\n"),
    )
    .unwrap();

    // Um teste neste binário: pode definir o ambiente do processo.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var("XDG_CONFIG_HOME", &config);
        std::env::set_var("XDG_DATA_HOME", &data);
        std::env::set_var("HOME", dir.path());
    }
    let daemon = Path::new(env!("CARGO_BIN_EXE_flux-daemon"));
    let (mut ui, privileged) =
        Client::connect_as_ui_with_binary(daemon, Duration::from_secs(10)).unwrap();
    assert!(privileged);
    ui.call("project.add", json!({"path": repo})).unwrap();
    let ws = ui.call("workspace.list", json!({})).unwrap()[0]["id"].clone();
    let thread = ui
        .call(
            "acp.thread_create",
            json!({"workspace_id": ws, "provider_id": "mock", "mode": "ask"}),
        )
        .unwrap();

    let result = ui
        .call("acp.commit_message", json!({"thread_id": thread["id"]}))
        .unwrap();
    assert!(
        result["message"].as_str().is_some_and(|m| !m.is_empty()),
        "{result}"
    );
    let history = ui
        .call("acp.thread_history", json!({"thread_id": thread["id"]}))
        .unwrap();
    assert_eq!(history["turns"].as_array().map_or(0, Vec::len), 0);
    let _ = ui.call("daemon.shutdown", json!({}));
}
