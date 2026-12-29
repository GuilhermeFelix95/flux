#![cfg(unix)]

use std::{
    fs,
    os::unix::net::UnixStream,
    path::Path,
    process::{Child, Command},
    thread,
    time::Duration,
};

use flux_protocol::{ProjectMention, encode_project_mention, read_frame, write_frame};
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

#[test]
fn memory_ipc_blocks_unauthenticated_mutations_and_project_mentions_expand_from_db() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let daemon = Path::new(env!("CARGO_BIN_EXE_flux-daemon"));
    let mock = daemon.with_file_name("examples").join("mock_agent");
    assert!(mock.is_file(), "compile o exemplo mock_agent");
    let config = root.join("c/flux");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.toml"),
        format!("[acp.providers.mock]\ncommand = [{mock:?}]\n"),
    )
    .unwrap();
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    assert!(
        Command::new("git")
            .current_dir(&repo)
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );
    let capture = root.join("captured.json");

    let _daemon = Daemon(
        Command::new(daemon)
            .env("HOME", root)
            .env("XDG_CONFIG_HOME", root.join("c"))
            .env("XDG_DATA_HOME", root.join("d"))
            .env("XDG_STATE_HOME", root.join("s"))
            .env("XDG_RUNTIME_DIR", root.join("r"))
            .env("FLUX_TEST_PROMPT_CAPTURE", &capture)
            .spawn()
            .unwrap(),
    );
    let mut app = Client::connect(&root.join("r/flux/daemon.sock"));

    let proj = app.call("project.add", json!({"path": repo}));
    let proj_id = proj["id"].as_str().unwrap().to_owned();
    let proj_name = proj["name"].as_str().unwrap().to_owned();
    let proj_root = proj["root_path"].as_str().unwrap().to_owned();

    // Cliente comum no socket compartilhado não pode gravar memória persistente.
    let err = app.request(
        "memory.create",
        json!({"scope": "global", "content": "tentativa", "confirmed": true}),
    );
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("interface autenticada"),
        "{err}"
    );
    assert!(app.call("memory.list", json!({})).as_array().unwrap().is_empty());

    // Menção # com root_path forjado precisa expandir usando o caminho real do SQLite.
    let ws_id = app.call("workspace.list", json!({}))[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let thread_id = app.call(
        "acp.thread_create",
        json!({"workspace_id": ws_id, "provider_id": "mock"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let spoofed = encode_project_mention(&ProjectMention {
        id: proj_id,
        name: "NomeFalso".into(),
        root_path: "/etc/shadow".into(),
    });
    let prompt = format!("Analise {spoofed} e issue #42");
    app.call(
        "acp.prompt",
        json!({"thread_id": thread_id, "text": prompt, "include_memory": false}),
    );
    let captured = (0..200)
        .find_map(|_| {
            thread::sleep(Duration::from_millis(25));
            fs::read_to_string(&capture).ok()
        })
        .expect("agente não recebeu prompt");
    assert!(captured.contains(&proj_root), "root_path real ausente: {captured}");
    assert!(captured.contains(&proj_name), "nome real ausente: {captured}");
    assert!(!captured.contains("/etc/shadow"), "caminho forjado vazou: {captured}");
    assert!(!captured.contains("#[flux-project:"), "token bruto vazou: {captured}");
    assert!(captured.contains("#42"), "hash literal perdido: {captured}");

    let history = app.call("acp.thread_history", json!({"thread_id": thread_id}));
    assert_eq!(history["turns"][0]["prompt"], prompt);
    let threads = app.call("acp.thread_list", json!({}));
    assert!(threads[0]["title"].as_str().unwrap().contains("#NomeFalso"));
    assert!(!threads[0]["title"].as_str().unwrap().contains("flux-project"));
}
