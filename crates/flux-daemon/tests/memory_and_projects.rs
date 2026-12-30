#![cfg(unix)]

use std::{
    fs,
    os::unix::net::UnixStream,
    path::Path,
    process::{Child, Command},
    thread,
    time::Duration,
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use flux_protocol::{FollowupTask, QueuedPrompt, read_frame, write_frame};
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
fn memory_ipc_blocks_unauthenticated_access_and_project_mentions_use_trusted_db() {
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

    // Cliente comum no socket compartilhado não pode consultar nem gravar memória persistente.
    let err_create = app.request(
        "memory.create",
        json!({"scope": "global", "content": "tentativa", "confirmed": true}),
    );
    assert!(
        err_create["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("interface autenticada"),
        "{err_create}"
    );
    let err_list = app.request("memory.list", json!({}));
    assert!(
        err_list["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("interface autenticada"),
        "{err_list}"
    );

    // Também não pode solicitar include_memory=true em acp.prompt.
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
    let err_mem_prompt = app.request(
        "acp.prompt",
        json!({"thread_id": thread_id, "text": "oi", "include_memory": true}),
    );
    assert!(
        err_mem_prompt["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("interface autenticada"),
        "{err_mem_prompt}"
    );

    // Token legado com name e root_path forjados deve expandir e rotular usando os valores reais do SQLite.
    let spoofed_json = json!({"id": proj_id, "name": "NomeFalso", "root_path": "/etc/shadow"});
    let spoofed = format!(
        "#[flux-project:{}]",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&spoofed_json).unwrap())
    );
    let prompt = format!("Analise {spoofed} e issue #42");
    app.call(
        "acp.prompt",
        json!({"thread_id": thread_id, "text": prompt}),
    );
    let captured = (0..200)
        .find_map(|_| {
            thread::sleep(Duration::from_millis(25));
            fs::read_to_string(&capture).ok()
        })
        .expect("agente não recebeu prompt");
    assert!(
        captured.contains(&proj_root),
        "root_path real ausente: {captured}"
    );
    assert!(
        captured.contains(&proj_name),
        "nome real ausente: {captured}"
    );
    assert!(
        !captured.contains("NomeFalso"),
        "nome forjado vazou: {captured}"
    );
    assert!(
        !captured.contains("/etc/shadow"),
        "caminho forjado vazou: {captured}"
    );
    assert!(
        !captured.contains("#[flux-project:"),
        "token bruto vazou: {captured}"
    );
    assert!(
        !captured.contains("<flux_memory>"),
        "memória não deve ser injetada por padrão: {captured}"
    );
    assert!(captured.contains("#42"), "hash literal perdido: {captured}");

    let history = app.call("acp.thread_history", json!({"thread_id": thread_id}));
    assert_eq!(history["turns"][0]["prompt"], prompt);
    let threads = app.call("acp.thread_list", json!({}));
    assert!(
        threads[0]["title"]
            .as_str()
            .unwrap()
            .contains(&format!("#{proj_name}")),
        "título deveria usar nome confiável do DB: {}",
        threads[0]["title"]
    );
    assert!(
        !threads[0]["title"].as_str().unwrap().contains("NomeFalso"),
        "título não deve usar nome forjado: {}",
        threads[0]["title"]
    );
}

#[test]
fn queued_prompt_and_followup_default_to_memory_opt_out() {
    let qp: QueuedPrompt = serde_json::from_value(json!({
        "id": "qp_1",
        "thread_id": "thr_1",
        "text": "continuar",
        "created_at": 1,
        "status": "awaiting_turn"
    }))
    .unwrap();
    assert!(!qp.include_memory);
    assert!(!qp.memory_explicit_projects_only);

    let fu: FollowupTask = serde_json::from_value(json!({
        "id": "fu_1",
        "parent_thread_id": "thr_1",
        "thread_id": "thr_2",
        "workspace_id": "ws_1",
        "title": "Follow-up",
        "prompt": "fazer depois",
        "status": "waiting",
        "created_at": 1
    }))
    .unwrap();
    assert!(!fu.include_memory);
    assert!(!fu.memory_explicit_projects_only);
}
