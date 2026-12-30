//! Escolha da reserva pelo canal privado da UI e sua persistência após reiniciar o daemon.
//! Um único teste neste binário: define o ambiente do processo.

use std::{
    os::unix::net::UnixStream,
    path::Path,
    thread,
    time::{Duration, Instant},
};

use flux_client::Client;
use flux_protocol::{PROTOCOL_VERSION, read_frame, write_frame};
use serde_json::{Value, json};

fn wait_for(
    client: &mut Client,
    method: &str,
    params: Value,
    done: impl Fn(&Value) -> bool,
) -> Value {
    let start = Instant::now();
    loop {
        let value = client.call(method, params.clone()).unwrap();
        if done(&value) {
            return value;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{method}: {value}"
        );
        thread::sleep(Duration::from_millis(25));
    }
}

fn public_call(socket: &Path, method: &str, params: Value) -> Value {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let requests = [
        (
            "daemon.hello",
            json!({"protocol_version": PROTOCOL_VERSION}),
        ),
        (method, params),
    ];
    let mut last = Value::Null;
    for (id, (method, params)) in requests.into_iter().enumerate() {
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        write_frame(&mut stream, request.to_string().as_bytes()).unwrap();
        loop {
            last = serde_json::from_slice(&read_frame(&mut stream).unwrap()).unwrap();
            if last["id"] == id {
                break;
            }
        }
    }
    last
}

#[test]
fn reserve_chosen_in_the_ui_survives_a_daemon_restart() {
    let dir = tempfile::tempdir().unwrap();
    let binary = Path::new(env!("CARGO_BIN_EXE_flux-daemon"));
    let mock = binary.with_file_name("examples").join("mock_agent");
    let log = dir.path().join("backup.log");
    let toml = format!(
        "[acp.providers.mock]\ncommand = [{mock:?}, \"--quota\"]\n\
         [acp.providers.backup]\ncommand = [{mock:?}, {:?}]\n",
        format!("--log={}", log.display())
    );
    let config = dir.path().join("c/flux");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), toml).unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = std::process::Command::new("git")
        .current_dir(&repo)
        .args(["init", "-q"])
        .status();
    assert!(git.unwrap().success());
    unsafe {
        std::env::set_var("HOME", dir.path());
        std::env::set_var("XDG_CONFIG_HOME", dir.path().join("c"));
        std::env::set_var("XDG_DATA_HOME", dir.path().join("d"));
        std::env::set_var("XDG_STATE_HOME", dir.path().join("s"));
        std::env::set_var("XDG_RUNTIME_DIR", dir.path().join("r"));
    }
    let connect = || Client::connect_as_ui_with_binary(binary, Duration::from_secs(5)).unwrap();
    let (mut ui, privileged) = connect();
    assert!(privileged);
    ui.call("project.add", json!({"path": repo})).unwrap();
    let workspace = ui.call("workspace.list", json!({})).unwrap()[0]["id"].clone();
    wait_for(&mut ui, "acp.providers", json!({}), |list| {
        list.as_array().unwrap().iter().any(|p| {
            p["id"] == "backup" && !p["config_options"].as_array().unwrap_or(&vec![]).is_empty()
        })
    });

    let choice = json!({"provider": "backup", "model": "smart"});
    let refused = public_call(
        &dir.path().join("r/flux/daemon.sock"),
        "acp.reserve_set",
        choice.clone(),
    );
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("canal privado"),
        "{refused}"
    );
    assert!(
        ui.call(
            "acp.reserve_set",
            json!({"provider": "backup", "model": "x"})
        )
        .is_err()
    );
    let saved = ui.call("acp.reserve_set", choice).unwrap();
    assert_eq!(saved["source"], "app");

    let params = json!({"workspace_id": workspace, "provider_id": "mock"});
    let thread = ui.call("acp.thread_create", params).unwrap()["id"].clone();
    ui.call("acp.prompt", json!({"thread_id": thread, "text": "antes"}))
        .unwrap();
    let history = json!({"thread_id": thread});
    let finished = |turns: usize| {
        move |h: &Value| {
            h["turns"].as_array().unwrap().len() == turns
                && h["turns"][turns - 1]["status"] == "completed"
        }
    };
    wait_for(&mut ui, "acp.thread_history", history.clone(), finished(2));

    ui.call("daemon.shutdown", json!({})).unwrap();
    drop(ui);
    let (mut ui, _) = connect();
    assert_eq!(
        ui.call("acp.reserve_get", json!({})).unwrap()["model"],
        "smart"
    );
    ui.call("acp.prompt", json!({"thread_id": thread, "text": "depois"}))
        .unwrap();
    wait_for(&mut ui, "acp.thread_history", history, finished(3));
    let last = std::fs::read_to_string(&log).unwrap();
    let last: Value = serde_json::from_str(last.lines().last().unwrap()).unwrap();
    // O agente reinicia em "fast": só a reserva gravada na conversa leva a "smart".
    assert_eq!(last["model"], "smart", "{last}");
    ui.call("daemon.shutdown", json!({})).unwrap();
}
