use std::{
    fs,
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
    fs::create_dir_all(&config).unwrap();
    let toml = format!("[acp.providers.mock]\ncommand = [{:?}]\n", mock);
    fs::write(config.join("config.toml"), toml).unwrap();
    let repo = dir.join("repo");
    fs::create_dir(&repo).unwrap();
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
fn prompt_queue_enqueues_while_awaiting_response_and_dequeues() {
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

    // Abre uma pergunta pendente para forçar status `awaiting_response`.
    let ask_socket = socket.clone();
    let ask_thread = thread_id.clone();
    let ask_handle = thread::spawn(move || {
        let mut mcp = Client::connect(&ask_socket);
        mcp.call(
            "acp.ask_question",
            json!({
                "thread_id": ask_thread,
                "questions": [{
                    "question": "Qual opção?",
                    "options": ["A", "B"]
                }]
            }),
        )
    });

    let _pending_q = (0..100)
        .find_map(|_| {
            let list = app.call("acp.pending_questions", json!({}));
            if list.as_array().is_some_and(|a| !a.is_empty()) {
                Some(list)
            } else {
                thread::sleep(Duration::from_millis(20));
                None
            }
        })
        .expect("pergunta não apareceu");

    // Enquanto aguarda resposta do usuário, novas mensagens sempre entram na fila.
    app.call(
        "acp.prompt",
        json!({ "thread_id": thread_id, "text": "Primeira na fila" }),
    );
    app.call(
        "acp.prompt",
        json!({ "thread_id": thread_id, "text": "Segunda na fila" }),
    );

    let queued = app.call("acp.queued_prompts", json!({ "thread_id": thread_id }));
    let list = queued.as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["status"], "awaiting_response");
    assert_eq!(list[0]["text"], "Primeira na fila");
    assert_eq!(list[1]["text"], "Segunda na fila");

    // Remove o primeiro item da fila.
    let first_id = list[0]["id"].as_str().unwrap().to_owned();
    app.call(
        "acp.dequeue_prompt",
        json!({ "thread_id": thread_id, "queue_id": first_id }),
    );
    let after = app.call("acp.queued_prompts", json!({ "thread_id": thread_id }));
    let after_list = after.as_array().unwrap();
    assert_eq!(after_list.len(), 1);
    assert_eq!(after_list[0]["text"], "Segunda na fila");

    // Limpa a pergunta pendente.
    app.call("acp.cancel", json!({ "thread_id": thread_id }));
    let _ = ask_handle.join().unwrap();
}

#[test]
fn followup_task_runs_in_parallel_and_preserves_history() {
    let dir = tempfile::tempdir().unwrap();
    let (_daemon, socket) = spawn_daemon(dir.path());
    let mut app = Client::connect(&socket);

    app.call("project.add", json!({"path": dir.path().join("repo")}));
    let workspace = app.call("workspace.list", json!({}))[0]["id"].clone();
    let parent_id = app.call(
        "acp.thread_create",
        json!({"workspace_id": workspace, "provider_id": "mock", "mode": "autonomous"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let created = app.call(
        "acp.create_followup_task",
        json!({
            "parent_thread_id": parent_id,
            "prompt": "Executar tarefa paralela de teste",
            "title": "Follow-up teste",
            "mode": "parallel",
            "use_worktree": false
        }),
    );
    let fu_thread_id = created["thread_id"].as_str().unwrap().to_owned();
    assert_eq!(created["parent_thread_id"], parent_id);
    assert_eq!(created["workspace_id"], workspace);
    assert_eq!(created["status"], "running");

    // Aguarda finalizar e ocultar da lista mantendo histórico acessível.
    let finished = (0..150)
        .find_map(|_| {
            let list = app.call("acp.followup_tasks", json!({ "thread_id": parent_id }));
            let item = list.as_array()?.first()?.clone();
            if item["hidden"] == true {
                Some(item)
            } else {
                thread::sleep(Duration::from_millis(30));
                None
            }
        })
        .expect("follow-up não finalizou");
    assert_eq!(finished["hidden"], true);
    assert!(finished["summary"].is_string());

    // Thread oculta não aparece em acp.thread_list, mas acp.thread_history continua acessível.
    let threads = app.call("acp.thread_list", json!({}));
    assert!(
        !threads
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == fu_thread_id),
        "thread temporária deveria estar oculta da sidebar após finalizar"
    );
    let history = app.call("acp.thread_history", json!({ "thread_id": fu_thread_id }));
    assert_eq!(history["thread"]["id"], fu_thread_id);

    // Adversarial: mesmo forjando `approved_worktree: true`, nenhum worktree é criado —
    // o daemon apenas abre um pedido `pending_approval` aguardando decisão pelo canal --ui-fd.
    let ws_before = app
        .call("workspace.list", json!({}))
        .as_array()
        .unwrap()
        .len();
    app.id += 1;
    let req = json!({
        "jsonrpc": "2.0",
        "id": app.id,
        "method": "acp.create_followup_task",
        "params": {
            "parent_thread_id": parent_id,
            "prompt": "Tarefa grande",
            "mode": "wait",
            "use_worktree": true,
            "approved_worktree": true
        }
    });
    write_frame(&mut app.stream, req.to_string().as_bytes()).unwrap();
    let msg: Value = loop {
        let m: Value = serde_json::from_slice(&read_frame(&mut app.stream).unwrap()).unwrap();
        if m["id"] == app.id {
            break m;
        }
    };
    assert_eq!(
        msg["result"]["pending_approval"], true,
        "approved_worktree=true forjado não pode criar worktree direto: {msg}"
    );
    let ws_after = app
        .call("workspace.list", json!({}))
        .as_array()
        .unwrap()
        .len();
    assert_eq!(
        ws_before, ws_after,
        "nenhum worktree deveria ter sido criado"
    );

    // Adversarial: conexão não-UI não pode aprovar worktree.
    let mut attacker = Client::connect(&socket);
    attacker.id += 1;
    let att_req = json!({
        "jsonrpc": "2.0",
        "id": attacker.id,
        "method": "acp.approve_worktree",
        "params": { "thread_id": parent_id }
    });
    write_frame(&mut attacker.stream, att_req.to_string().as_bytes()).unwrap();
    let att_msg: Value = loop {
        let m: Value = serde_json::from_slice(&read_frame(&mut attacker.stream).unwrap()).unwrap();
        if m["id"] == attacker.id {
            break m;
        }
    };
    assert!(
        att_msg.get("error").is_some(),
        "cliente não-UI não deveria chamar acp.approve_worktree: {att_msg}"
    );
}

#[test]
fn waiting_followup_stays_waiting_while_parent_turn_resolves_question_and_permission() {
    let dir = tempfile::tempdir().unwrap();
    let (_daemon, socket) = spawn_daemon(dir.path());
    let mut app = Client::connect(&socket);

    app.call("project.add", json!({"path": dir.path().join("repo")}));
    let workspace = app.call("workspace.list", json!({}))[0]["id"].clone();
    // Modo `ask`: o mock_agent pausa aguardando permissão, mantendo o turno pai ativo.
    let parent_id = app.call(
        "acp.thread_create",
        json!({"workspace_id": workspace, "provider_id": "mock", "mode": "ask"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Inicia turno pai (vai ficar ativo aguardando aprovação de permissão).
    app.call(
        "acp.prompt",
        json!({ "thread_id": parent_id, "text": "turno pai longo" }),
    );
    let perm_id = (0..100)
        .find_map(|_| {
            let hist = app.call("acp.thread_history", json!({ "thread_id": parent_id }));
            let list = hist["pending"].as_array()?;
            if !list.is_empty() {
                list[0]["request_id"].as_u64()
            } else {
                thread::sleep(Duration::from_millis(20));
                None
            }
        })
        .expect("permissão do turno pai não apareceu");

    // Cria follow-up com mode="wait" enquanto o turno pai está ativo.
    let fu = app.call(
        "acp.create_followup_task",
        json!({
            "parent_thread_id": parent_id,
            "prompt": "follow-up que deve esperar",
            "mode": "wait",
            "use_worktree": false
        }),
    );
    assert_eq!(fu["status"], "waiting");

    // Abre e responde uma pergunta enquanto o turno pai continua ativo.
    let ask_socket = socket.clone();
    let ask_thread = parent_id.clone();
    let ask_handle = thread::spawn(move || {
        let mut mcp = Client::connect(&ask_socket);
        mcp.call(
            "acp.ask_question",
            json!({
                "thread_id": ask_thread,
                "questions": [{ "question": "Continuar?", "options": ["Sim", "Não"] }]
            }),
        )
    });
    let q_req_id = (0..100)
        .find_map(|_| {
            let list = app.call("acp.pending_questions", json!({}));
            if list.as_array().is_some_and(|a| !a.is_empty()) {
                list[0]["request_id"].as_str().map(ToOwned::to_owned)
            } else {
                thread::sleep(Duration::from_millis(20));
                None
            }
        })
        .expect("pergunta não apareceu");
    app.call(
        "acp.answer_question",
        json!({
            "request_id": q_req_id,
            "cancelled": false,
            "answers": [{ "question": "Continuar?", "selected": ["Sim"], "custom": null }]
        }),
    );
    let _ = ask_handle.join().unwrap();

    // Regressão: responder pergunta com turno pai ativo NÃO pode liberar o follow-up `wait`!
    let list_during = app.call("acp.followup_tasks", json!({ "thread_id": parent_id }));
    assert_eq!(
        list_during[0]["status"], "waiting",
        "follow-up mode=wait disparou prematuramente enquanto o turno pai ainda estava ativo!"
    );

    // Agora conclui a permissão do turno pai e espera o turno pai terminar.
    app.call(
        "acp.resolve_permission",
        json!({ "thread_id": parent_id, "request_id": perm_id, "decision": "approve_once" }),
    );
    let started_after = (0..150)
        .find_map(|_| {
            let list = app.call("acp.followup_tasks", json!({ "thread_id": parent_id }));
            let st = list[0]["status"].as_str().unwrap_or("");
            if st != "waiting" {
                Some(st.to_owned())
            } else {
                thread::sleep(Duration::from_millis(25));
                None
            }
        })
        .expect("follow-up mode=wait não iniciou após término do turno pai");
    assert!(matches!(
        started_after.as_str(),
        "running" | "completed" | "failed"
    ));
}
