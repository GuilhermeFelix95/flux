use std::{
    os::unix::net::UnixStream,
    path::Path,
    process::{Child, Command},
    thread,
    time::Duration,
};

use flux_protocol::{read_frame, write_frame};
use serde_json::{Value, json};

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Client {
    stream: UnixStream,
    id: u64,
    events: Vec<Value>,
}

impl Client {
    fn read(&mut self) -> Value {
        serde_json::from_slice(&read_frame(&mut self.stream).unwrap()).unwrap()
    }

    fn call_raw(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let request = json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params});
        write_frame(&mut self.stream, request.to_string().as_bytes()).unwrap();
        loop {
            let message = self.read();
            if message["id"] == self.id {
                return message;
            }
            self.events.push(message["params"].clone());
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        let message = self.call_raw(method, params);
        assert!(message.get("error").is_none(), "{method}: {message}");
        message["result"].clone()
    }

    /// Próximo evento do tipo pedido, inclusive os que chegaram antes.
    fn event(&mut self, kind: &str) -> Value {
        loop {
            if let Some(at) = self.events.iter().position(|e| e["kind"] == kind) {
                return self.events.drain(..=at).next_back().unwrap();
            }
            let message = self.read();
            self.events.push(message["params"].clone());
        }
    }
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git").current_dir(dir).args(args).status();
    assert!(status.unwrap().success());
}

#[test]
fn turn_streams_asks_permission_and_persists() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = Path::new(env!("CARGO_BIN_EXE_flux-daemon"));
    let mock = daemon.with_file_name("examples").join("mock_agent");
    assert!(mock.is_file(), "compile o exemplo mock_agent");
    let config = dir.path().join("c/flux");
    std::fs::create_dir_all(&config).unwrap();
    let toml = format!("[acp.providers.mock]\ncommand = [{:?}]\n", mock);
    std::fs::write(config.join("config.toml"), toml).unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);

    let _daemon = Daemon(
        Command::new(daemon)
            .env("HOME", dir.path())
            .env("XDG_CONFIG_HOME", dir.path().join("c"))
            .env("XDG_DATA_HOME", dir.path().join("d"))
            .env("XDG_STATE_HOME", dir.path().join("s"))
            .env("XDG_RUNTIME_DIR", dir.path().join("r"))
            .spawn()
            .unwrap(),
    );
    let socket = dir.path().join("r/flux/daemon.sock");
    let stream = (0..200)
        .find_map(|_| {
            thread::sleep(Duration::from_millis(25));
            UnixStream::connect(&socket).ok()
        })
        .expect("daemon não abriu o socket");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut client = Client {
        stream,
        id: 0,
        events: Vec::new(),
    };

    client.call("project.add", json!({"path": repo}));
    let workspace = client.call("workspace.list", json!({}))[0]["id"].clone();
    let thread = client.call(
        "acp.thread_create",
        json!({"workspace_id": workspace, "provider_id": "mock"}),
    )["id"]
        .clone();
    client.call("acp.thread_history", json!({"thread_id": thread}));
    let initial = client.event("config_options");
    assert_eq!(initial["data"]["options"][0]["id"], "model");
    assert_eq!(initial["data"]["options"][0]["current"], "fast");
    assert_eq!(initial["data"]["options"][1]["id"], "effort");
    assert_eq!(initial["data"]["options"][1]["current"], "medium");

    client.call(
        "acp.set_config",
        json!({"thread_id": thread, "config_id": "model", "value": "smart"}),
    );
    client.call(
        "acp.set_config",
        json!({"thread_id": thread, "config_id": "effort", "value": "high"}),
    );
    let mut updated = client.event("config_options");
    while updated["data"]["options"][1]["current"] != "high" {
        updated = client.event("config_options");
    }
    assert_eq!(updated["data"]["options"][0]["current"], "smart");
    assert_eq!(updated["data"]["options"][1]["current"], "high");

    // A escolha é só desta conversa: outra, nova, fica no padrão do agente.
    let other = client.call(
        "acp.thread_create",
        json!({"workspace_id": workspace, "provider_id": "mock"}),
    )["id"]
        .clone();
    client.events.clear();
    let opened = client.call("acp.thread_history", json!({"thread_id": other}));
    assert_eq!(opened["config_options"][0]["current"], "fast");
    assert_eq!(opened["config_options"][1]["current"], "medium");
    // Eventos atrasados da primeira conversa ainda podem chegar.
    let mut fresh = client.event("config_options");
    while fresh["thread_id"] != other {
        fresh = client.event("config_options");
    }
    assert_eq!(fresh["data"]["options"][0]["current"], "fast");
    assert_eq!(fresh["data"]["options"][1]["current"], "medium");
    let mine = client.call("acp.thread_history", json!({"thread_id": thread}));
    assert_eq!(mine["config_options"][0]["current"], "smart");
    client.call("acp.thread_delete", json!({"thread_id": other}));
    client.events.clear();

    client.call("acp.prompt", json!({"thread_id": thread, "text": "teste"}));

    assert_eq!(client.event("message")["data"]["text"], "Vou ");
    let ask = client.event("permission_requested");
    assert_eq!(ask["data"]["title"], "cargo test");
    let waiting = client.call("acp.thread_list", json!({}));
    assert_eq!(waiting[0]["state"], "waiting_approval");
    // Quem reconecta ainda vê o pedido e o texto já recebido.
    let past = client.call("acp.thread_history", json!({"thread_id": thread}));
    assert_eq!(past["pending"][0]["title"], "cargo test");
    assert_eq!(past["events"][0]["data"]["text"], "Vou rodar.");

    client.call(
        "acp.resolve_permission",
        json!({"thread_id": thread, "request_id": ask["data"]["request_id"], "decision": "approve_once"}),
    );
    assert_eq!(client.event("message")["data"]["text"], "sim");
    let done = client.event("turn_finished");
    assert_eq!(done["data"]["status"], "completed");
    assert_eq!(done["data"]["checkpoint"], "1..2");

    let past = client.call("acp.thread_history", json!({"thread_id": thread}));
    assert_eq!(past["thread"]["title"], "teste");
    assert_eq!(past["thread"]["state"], "done");
    assert_eq!(past["turns"][0]["status"], "completed");
    let kinds: Vec<&str> = past["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "message",
            "permission_requested",
            "permission_resolved",
            "message"
        ]
    );

    let renamed = client.call(
        "acp.thread_rename",
        json!({"thread_id": thread, "title": "  Conversa Renomeada  "}),
    );
    assert_eq!(renamed["title"], "Conversa Renomeada");
    assert_eq!(client.event("title")["data"]["title"], "Conversa Renomeada");
    assert_eq!(
        client.call("acp.thread_list", json!({}))[0]["title"],
        "Conversa Renomeada"
    );
    let empty_err = client.call_raw(
        "acp.thread_rename",
        json!({"thread_id": thread, "title": "   "}),
    );
    assert!(empty_err.get("error").is_some(), "{empty_err}");
    let long_err = client.call_raw(
        "acp.thread_rename",
        json!({"thread_id": thread, "title": "a".repeat(81)}),
    );
    assert!(long_err.get("error").is_some(), "{long_err}");

    client.call("acp.thread_delete", json!({"thread_id": thread}));
    assert_eq!(client.call("acp.thread_list", json!({})), json!([]));
}
