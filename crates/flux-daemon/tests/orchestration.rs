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
}

impl Client {
    fn connect(socket: &Path) -> Self {
        let stream = (0..200)
            .find_map(|_| {
                thread::sleep(Duration::from_millis(25));
                UnixStream::connect(socket).ok()
            })
            .expect("daemon não abriu o socket");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        Self { stream, id: 0 }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let request = json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params});
        write_frame(&mut self.stream, request.to_string().as_bytes()).unwrap();
        loop {
            let message: Value =
                serde_json::from_slice(&read_frame(&mut self.stream).unwrap()).unwrap();
            if message["id"] == self.id {
                return message;
            }
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        let message = self.request(method, params);
        assert!(message.get("error").is_none(), "{method}: {message}");
        message["result"].clone()
    }
}

fn spawn_daemon(dir: &Path) -> (Daemon, std::path::PathBuf) {
    let daemon = Path::new(env!("CARGO_BIN_EXE_flux-daemon"));
    let mock = daemon.with_file_name("examples").join("mock_agent");
    assert!(mock.is_file(), "compile o exemplo mock_agent");
    let config = dir.join("c/flux");
    std::fs::create_dir_all(&config).unwrap();
    let toml = format!("[acp.providers.mock]\ncommand = [{:?}]\n", mock);
    std::fs::write(config.join("config.toml"), toml).unwrap();
    let repo = dir.join("repo");
    std::fs::create_dir(&repo).unwrap();
    assert!(
        Command::new("git")
            .current_dir(&repo)
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );

    let child = Daemon(
        Command::new(daemon)
            .env("HOME", dir)
            .env("XDG_CONFIG_HOME", dir.join("c"))
            .env("XDG_DATA_HOME", dir.join("d"))
            .env("XDG_STATE_HOME", dir.join("s"))
            .env("XDG_RUNTIME_DIR", dir.join("r"))
            .spawn()
            .unwrap(),
    );
    (child, dir.join("r/flux/daemon.sock"))
}

#[test]
fn orchestration_capabilities_status_and_validation() {
    let dir = tempfile::tempdir().unwrap();
    let (_daemon, socket) = spawn_daemon(dir.path());
    let mut app = Client::connect(&socket);

    app.call("project.add", json!({"path": dir.path().join("repo")}));
    let workspace = app.call("workspace.list", json!({}))[0]["id"].clone();
    let thread_id = app.call(
        "acp.thread_create",
        json!({"workspace_id": workspace, "provider_id": "mock"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 1. acp.orchestrator_capabilities lista provedores disponíveis e filtra por search.
    let caps = app.call("acp.orchestrator_capabilities", json!({}));
    let providers = caps["providers"].as_array().unwrap();
    assert!(providers.iter().any(|p| p["id"] == "mock"));

    let filtered = app.call("acp.orchestrator_capabilities", json!({"search": "mock"}));
    assert_eq!(filtered["providers"].as_array().unwrap().len(), 1);
    assert_eq!(filtered["providers"][0]["id"], "mock");

    let empty = app.call(
        "acp.orchestrator_capabilities",
        json!({"search": "provedor-inexistente-xyz"}),
    );
    assert!(empty["providers"].as_array().unwrap().is_empty());

    // 2. acp.subagents começa vazio.
    let subs = app.call("acp.subagents", json!({"thread_id": thread_id}));
    assert_eq!(subs, json!([]));

    // 3. acp.task_status retorna erro em id inexistente.
    let missing = app.request("acp.task_status", json!({"task_id": "task_nao_existe"}));
    assert!(missing.get("error").is_some());

    // 4. acp.delegate_task valida erro em provedor inexistente.
    let bad_provider = app.request(
        "acp.delegate_task",
        json!({
            "parent_thread_id": thread_id,
            "task": "Faça algo",
            "provider": "provedor-inexistente"
        }),
    );
    assert!(bad_provider.get("error").is_some());
}
