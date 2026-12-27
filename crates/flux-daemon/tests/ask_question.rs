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

    fn call(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let request = json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params});
        write_frame(&mut self.stream, request.to_string().as_bytes()).unwrap();
        loop {
            let message: Value =
                serde_json::from_slice(&read_frame(&mut self.stream).unwrap()).unwrap();
            if message["id"] == self.id {
                assert!(message.get("error").is_none(), "{method}: {message}");
                return message["result"].clone();
            }
        }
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
fn ask_question_roundtrip_and_cancel() {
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

    // Fluxo 1: pergunta -> pendente -> resposta estruturada
    let ask_socket = socket.clone();
    let ask_thread = thread_id.clone();
    let ask_handle = thread::spawn(move || {
        let mut mcp = Client::connect(&ask_socket);
        mcp.call(
            "acp.ask_question",
            json!({
                "thread_id": ask_thread,
                "questions": [{
                    "question": "Qual runtime usar?",
                    "options": ["Python (Recomendado)", "Node"],
                    "multi_select": false
                }]
            }),
        )
    });

    let pending = (0..100)
        .find_map(|_| {
            let list = app.call("acp.pending_questions", json!({}));
            if list.as_array().is_some_and(|a| !a.is_empty()) {
                Some(list)
            } else {
                thread::sleep(Duration::from_millis(20));
                None
            }
        })
        .expect("pergunta não apareceu em acp.pending_questions");
    let req_id = pending[0]["request_id"].as_str().unwrap().to_owned();
    assert_eq!(pending[0]["thread_id"], thread_id);

    app.call(
        "acp.answer_question",
        json!({
            "request_id": req_id,
            "cancelled": false,
            "answers": [{
                "question": "Qual runtime usar?",
                "selected": ["Python (Recomendado)"],
                "custom": null
            }]
        }),
    );

    let answer = ask_handle.join().unwrap();
    assert_eq!(answer["cancelled"], false);
    assert_eq!(answer["answers"][0]["selected"][0], "Python (Recomendado)");
    assert_eq!(app.call("acp.pending_questions", json!({})), json!([]));

    // Fluxo 2: acp.cancel libera pergunta pendente com cancelled = true
    let ask_socket2 = socket.clone();
    let ask_thread2 = thread_id.clone();
    let cancel_handle = thread::spawn(move || {
        let mut mcp = Client::connect(&ask_socket2);
        mcp.call(
            "acp.ask_question",
            json!({
                "thread_id": ask_thread2,
                "questions": [{
                    "question": "Onde abrir?",
                    "options": ["Direita", "Flutuante"],
                    "multi_select": false
                }]
            }),
        )
    });

    let _pending2 = (0..100)
        .find_map(|_| {
            let list = app.call("acp.pending_questions", json!({}));
            if list.as_array().is_some_and(|a| !a.is_empty()) {
                Some(list)
            } else {
                thread::sleep(Duration::from_millis(20));
                None
            }
        })
        .expect("segunda pergunta não apareceu");

    app.call("acp.cancel", json!({"thread_id": thread_id}));
    let cancelled = cancel_handle.join().unwrap();
    assert_eq!(cancelled["cancelled"], true);
    assert_eq!(cancelled["answers"], json!([]));
    assert_eq!(app.call("acp.pending_questions", json!({})), json!([]));
}
