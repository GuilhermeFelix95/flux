mod support;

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

fn spawn_daemon(dir: &Path) -> (Daemon, std::path::PathBuf, Client) {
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

    let (child, stream) = support::spawn_with_ui(
        Command::new(daemon)
            .env("HOME", dir)
            .env("XDG_CONFIG_HOME", dir.join("c"))
            .env("XDG_DATA_HOME", dir.join("d"))
            .env("XDG_STATE_HOME", dir.join("s"))
            .env("XDG_RUNTIME_DIR", dir.join("r")),
    );
    (
        Daemon(child),
        dir.join("r/flux/daemon.sock"),
        Client { stream, id: 0 },
    )
}

#[test]
fn orchestration_capabilities_status_and_validation() {
    let dir = tempfile::tempdir().unwrap();
    let (_daemon, _socket, mut app) = spawn_daemon(dir.path());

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

fn write_acp_stub(dir: &Path) -> std::path::PathBuf {
    let stub = dir.join("acp_stub.py");
    let state = dir.join("stub_state.txt");
    let script = format!(
        r#"#!/usr/bin/env python3
import json, os, pathlib, subprocess, sys

state_file = pathlib.Path({state:?})

def next_sid():
    n = int(state_file.read_text().strip()) + 1 if state_file.exists() else 1
    state_file.write_text(str(n))
    return f"sess-{{n}}"

def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()

last_action = {{}}
roots = {{}}

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    rid = req.get("id")
    method = req.get("method")
    params = req.get("params") or {{}}
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": rid,
            "result": {{
                "protocolVersion": 1,
                "agentCapabilities": {{"loadSession": True}},
            }},
        }})
    elif method == "session/new":
        sid = next_sid()
        last_action[sid] = f"criado:{{sid}}"
        roots[sid] = pathlib.Path(params["cwd"])
        send({{"jsonrpc": "2.0", "id": rid, "result": {{"sessionId": sid}}}})
    elif method == "session/load":
        sid = params["sessionId"]
        last_action[sid] = f"retomado:{{sid}}"
        send({{"jsonrpc": "2.0", "id": rid, "result": {{}}}})
    elif method == "session/prompt":
        sid = params["sessionId"]
        text = last_action.get(sid, f"desconhecido:{{sid}}")
        if os.getenv("FLUX_TEST_CODE_WORKTREE"):
            root = roots[sid]
            assert "Perfil de teste" in params["prompt"][0]["text"]
            assert not (root / "somente-na-principal.txt").exists()
            (root / "entrega.txt").write_text("Entregue na worktree")
            subprocess.run(["git", "add", "entrega.txt"], cwd=root, check=True, stdout=sys.stderr)
            subprocess.run(["git", "-c", "user.name=Teste", "-c", "user.email=t@t", "commit", "-qm", "entrega"], cwd=root, check=True, stdout=sys.stderr)
            text = "Entrega concluída"
        send({{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{
                "sessionId": sid,
                "update": {{
                    "sessionUpdate": "agent_message_chunk",
                    "content": {{"type": "text", "text": text}},
                }},
            }},
        }})
        send({{"jsonrpc": "2.0", "id": rid, "result": {{"stopReason": "end_turn"}}}})
    elif rid is not None:
        send({{"jsonrpc": "2.0", "id": rid, "result": {{}}}})
"#,
        state = state
    );
    std::fs::write(&stub, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    stub
}

#[test]
fn resume_subagent_validation_and_end_to_end_stub() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = Path::new(env!("CARGO_BIN_EXE_flux-daemon"));
    let mock = daemon.with_file_name("examples").join("mock_agent");
    assert!(mock.is_file(), "compile o exemplo mock_agent");
    let stub = write_acp_stub(dir.path());

    let config = dir.path().join("c/flux");
    std::fs::create_dir_all(&config).unwrap();
    let toml = format!(
        "[acp.providers.mock]\ncommand = [{mock:?}]\n\n[acp.providers.stub]\ncommand = [\"python3\", {stub:?}]\n"
    );
    std::fs::write(config.join("config.toml"), toml).unwrap();

    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    assert!(
        Command::new("git")
            .current_dir(&repo)
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );

    let (child, stream) = support::spawn_with_ui(
        Command::new(daemon)
            .env("HOME", dir.path())
            .env("XDG_CONFIG_HOME", dir.path().join("c"))
            .env("XDG_DATA_HOME", dir.path().join("d"))
            .env("XDG_STATE_HOME", dir.path().join("s"))
            .env("XDG_RUNTIME_DIR", dir.path().join("r")),
    );
    let _daemon = Daemon(child);
    let mut app = Client { stream, id: 0 };

    app.call("project.add", json!({"path": repo}));
    let workspace = app.call("workspace.list", json!({}))[0]["id"].clone();
    let thread_1 = app.call(
        "acp.thread_create",
        json!({"workspace_id": workspace, "provider_id": "stub"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let thread_2 = app.call(
        "acp.thread_create",
        json!({"workspace_id": workspace, "provider_id": "stub"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Validação 1: task_id inexistente.
    let err_missing = app.request(
        "acp.delegate_task",
        json!({
            "parent_thread_id": thread_1,
            "task": "Corrija",
            "provider": "stub",
            "resume_task_id": "task_nao_existe"
        }),
    );
    let msg_missing = err_missing["error"]["message"].as_str().unwrap_or_default();
    assert!(
        msg_missing.contains("não encontrada"),
        "erro inesperado: {err_missing}"
    );

    // 1ª delegação: cria sessão sess-1.
    let run_1 = app.call(
        "acp.delegate_task",
        json!({
            "parent_thread_id": thread_1,
            "task": "Implemente a feature",
            "provider": "stub",
            "role": "Executor",
            "mode": "wait"
        }),
    );
    assert_eq!(run_1["status"], "completed", "{run_1}");
    assert_eq!(run_1["summary"], "criado:sess-1", "{run_1}");
    let task_1 = run_1["task_id"].as_str().unwrap().to_owned();

    // Validação 2: retomar tarefa de outra conversa deve falhar.
    let err_other_thread = app.request(
        "acp.delegate_task",
        json!({
            "parent_thread_id": thread_2,
            "task": "Tentar roubar sessão",
            "provider": "stub",
            "resume_task_id": task_1
        }),
    );
    let msg_other = err_other_thread["error"]["message"]
        .as_str()
        .unwrap_or_default();
    assert!(
        msg_other.contains("outra conversa"),
        "erro inesperado: {err_other_thread}"
    );

    // Validação 3: provedor incompatível deve falhar.
    let err_provider = app.request(
        "acp.delegate_task",
        json!({
            "parent_thread_id": thread_1,
            "task": "Retomar com provedor errado",
            "provider": "mock",
            "resume_task_id": task_1
        }),
    );
    let msg_provider = err_provider["error"]["message"]
        .as_str()
        .unwrap_or_default();
    assert!(
        msg_provider.contains("provedor incompatível"),
        "erro inesperado: {err_provider}"
    );

    // 2ª delegação com resume_task_id: deve chamar session/load com sess-1 (sem session/new).
    let run_2 = app.call(
        "acp.delegate_task",
        json!({
            "parent_thread_id": thread_1,
            "task": "Aplique correção da revisão",
            "provider": "stub",
            "role": "Executor",
            "mode": "wait",
            "resume_task_id": task_1
        }),
    );
    assert_eq!(run_2["status"], "completed", "{run_2}");
    assert_eq!(run_2["summary"], "retomado:sess-1", "{run_2}");
    let task_2 = run_2["task_id"].as_str().unwrap().to_owned();

    // 3ª delegação SEM resume_task_id (revisor): deve chamar session/new (sess-2 limpa).
    let run_3 = app.call(
        "acp.delegate_task",
        json!({
            "parent_thread_id": thread_1,
            "task": "Revise sem viés",
            "provider": "stub",
            "role": "Revisor",
            "mode": "wait"
        }),
    );
    assert_eq!(run_3["status"], "completed", "{run_3}");
    assert_eq!(run_3["summary"], "criado:sess-2", "{run_3}");

    // 4ª delegação encadeada (resume do task_2): deve continuar em sess-1.
    let run_4 = app.call(
        "acp.delegate_task",
        json!({
            "parent_thread_id": thread_1,
            "task": "Segunda rodada de correção",
            "provider": "stub",
            "role": "Executor",
            "mode": "wait",
            "resume_task_id": task_2
        }),
    );
    assert_eq!(run_4["status"], "completed", "{run_4}");
    assert_eq!(run_4["summary"], "retomado:sess-1", "{run_4}");
}

fn wait_for(app: &mut Client, thread: &str, done: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..400 {
        let history = app.call("acp.thread_history", json!({"thread_id": thread}));
        if done(&history) {
            return history;
        }
        thread::sleep(Duration::from_millis(25));
    }
    panic!("conversa {thread} não chegou ao estado esperado");
}

fn listed(app: &mut Client, thread: &str) -> bool {
    app.call("acp.thread_list", json!({}))
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == thread)
}

#[test]
fn subagent_conversation_survives_restart_and_accepts_follow_up() {
    let dir = tempfile::tempdir().unwrap();
    let capture = dir.path().join("prompt.json");
    let (first, socket, mut app) = spawn_daemon(dir.path());
    let repo = dir.path().join("repo");
    for args in [
        &["config", "user.email", "t@t"][..],
        &["config", "user.name", "t"],
        &["commit", "-q", "--allow-empty", "-m", "init"],
    ] {
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }

    app.call("project.add", json!({"path": repo}));
    let workspace = app.call("workspace.list", json!({}))[0]["id"].clone();
    let parent = app.call(
        "acp.thread_create",
        json!({"workspace_id": workspace, "provider_id": "mock"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let delegate = |app: &mut Client, task: &str, isolation: &str| {
        app.call(
            "acp.delegate_task",
            json!({
                "parent_thread_id": parent, "task": task, "provider": "mock",
                "model": "smart", "role": "Executor", "isolation": isolation, "mode": "wait"
            }),
        )
    };
    let run = delegate(&mut app, "Tarefa original XYZ", "worktree");
    let unopened = delegate(&mut app, "Nunca aberta", "shared");
    assert_eq!(run["status"], "completed", "{run}");
    // Sem usuário na delegação, comando fora do modo é negado.
    assert_eq!(run["summary"], "Vou rodar.nao", "{run}");
    let worktree = run["worktree_path"].as_str().unwrap();
    assert!(
        Path::new(worktree).starts_with(dir.path().join("d")),
        "{worktree}"
    );
    // Worktree limpa é removida ao final; alterações locais seriam preservadas.
    assert!(!Path::new(worktree).exists(), "{worktree}");
    let child = run["child_thread_id"].as_str().unwrap().to_owned();
    let other = unopened["child_thread_id"].as_str().unwrap().to_owned();
    assert!(!listed(&mut app, &child));

    let nested = app.request(
        "acp.delegate_task",
        json!({"parent_thread_id": child, "task": "recursão", "provider": "mock"}),
    );
    assert!(nested.get("error").is_some(), "{nested}");

    // Reinício: vínculo e histórico continuam.
    drop(first);
    std::fs::remove_file(&socket).ok();
    let _second = Daemon(
        Command::new(env!("CARGO_BIN_EXE_flux-daemon"))
            .env("HOME", dir.path())
            .env("XDG_CONFIG_HOME", dir.path().join("c"))
            .env("XDG_DATA_HOME", dir.path().join("d"))
            .env("XDG_STATE_HOME", dir.path().join("s"))
            .env("XDG_RUNTIME_DIR", dir.path().join("r"))
            .env("FLUX_TEST_PROMPT_CAPTURE", &capture)
            .spawn()
            .unwrap(),
    );
    let mut app = Client::connect(&socket);
    let saved = app.call("acp.subagents", json!({"thread_id": parent}));
    assert_eq!(saved.as_array().unwrap().len(), 2, "{saved}");
    let parent_history = app.call("acp.thread_history", json!({"thread_id": parent}));
    assert_eq!(parent_history["subagents"], saved);

    let task_id = run["task_id"].clone();
    let opened = app.call("acp.subagent_open", json!({"task_id": task_id}));
    assert_eq!(opened["id"], child.as_str());
    assert!(listed(&mut app, &child));

    let history = app.call("acp.thread_history", json!({"thread_id": child}));
    assert_eq!(history["subagents"], json!([]));
    assert_eq!(history["turns"][0]["prompt"], "Tarefa original XYZ");
    assert_eq!(history["turns"][0]["status"], "completed");
    assert!(history["turns"][0]["checkpoint"].is_string(), "{history}");
    assert!(
        history["events"].to_string().contains("rodar."),
        "{history}"
    );

    let swap = app.request(
        "acp.set_provider",
        json!({"thread_id": child, "provider_id": "mock"}),
    );
    assert!(swap.get("error").is_some(), "{swap}");

    app.call(
        "acp.prompt",
        json!({"thread_id": child, "text": "Ajuste extra"}),
    );
    // A worktree ausente é recriada antes do novo envio.
    assert!(Path::new(worktree).is_dir(), "{worktree}");
    let waiting = wait_for(&mut app, &child, |h| {
        !h["pending"].as_array().unwrap().is_empty()
    });
    app.call(
        "acp.resolve_permission",
        json!({
            "thread_id": child,
            "request_id": waiting["pending"][0]["request_id"],
            "decision": "approve_once"
        }),
    );
    let done = wait_for(&mut app, &child, |h| h["turns"][1]["status"] == "completed");
    assert!(done["events"].to_string().contains("notice"), "{done}");
    assert!(done["turns"][1]["checkpoint"].is_string(), "{done}");
    let sent = std::fs::read_to_string(&capture).unwrap();
    assert!(
        sent.contains("Tarefa original XYZ") && sent.contains("Ajuste extra"),
        "{sent}"
    );

    // Apagar a origem leva só as conversas nunca abertas.
    app.call("acp.thread_delete", json!({"thread_id": parent}));
    assert!(listed(&mut app, &child));
    let gone = app.request("acp.thread_history", json!({"thread_id": other}));
    assert!(gone.get("error").is_some(), "{gone}");
}

#[test]
fn subagent_reserve_model_keeps_provider_and_retries_quota() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("quota-once");
    let log = dir.path().join("mock.log");
    let daemon = Path::new(env!("CARGO_BIN_EXE_flux-daemon"));
    let mock = daemon.with_file_name("examples").join("mock_agent");
    assert!(mock.is_file(), "compile o exemplo mock_agent");
    let config = dir.path().join("c/flux");
    std::fs::create_dir_all(&config).unwrap();
    let toml = format!(
        "[acp.providers.mock]\ncommand = [{mock:?}, \"--script\", \"--quota-once={}\", \"--log={}\"]\n\n\
         [acp.reserve]\nprovider = \"mock\"\nmodel = \"smart\"\n",
        marker.display(),
        log.display()
    );
    std::fs::write(config.join("config.toml"), toml).unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    assert!(
        Command::new("git")
            .current_dir(&repo)
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );

    let (child, stream) = support::spawn_with_ui(
        Command::new(daemon)
            .env("HOME", dir.path())
            .env("XDG_CONFIG_HOME", dir.path().join("c"))
            .env("XDG_DATA_HOME", dir.path().join("d"))
            .env("XDG_STATE_HOME", dir.path().join("s"))
            .env("XDG_RUNTIME_DIR", dir.path().join("r")),
    );
    let _daemon = Daemon(child);
    let mut app = Client { stream, id: 0 };
    app.call("project.add", json!({"path": repo}));
    let workspace = app.call("workspace.list", json!({}))[0]["id"].clone();
    let parent = app.call(
        "acp.thread_create",
        json!({"workspace_id": workspace, "provider_id": "mock"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let run = app.call(
        "acp.delegate_task",
        json!({
            "parent_thread_id": parent,
            "task": "Tarefa com cota",
            "provider": "mock",
            "mode": "wait"
        }),
    );
    assert_eq!(run["status"], "completed", "{run}");
    assert_eq!(run["provider"], "mock", "{run}");
    assert_eq!(run["model"], "smart", "{run}");
    let history = app.call(
        "acp.thread_history",
        json!({"thread_id": run["child_thread_id"]}),
    );
    assert!(
        history["events"].to_string().contains("modelo reserva"),
        "{history}"
    );
    let lines: Vec<Value> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.last().unwrap()["model"], "smart", "{lines:?}");
}

#[test]
fn bot_code_delivers_a_local_branch_without_changing_the_main_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let daemon = Path::new(env!("CARGO_BIN_EXE_flux-daemon"));
    let stub = write_acp_stub(root);
    let config = root.join("c/flux");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        format!("[acp.providers.stub]\ncommand = [\"python3\", {stub:?}]\n"),
    )
    .unwrap();
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&repo)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{:?}: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q"]);
    git(&[
        "-c",
        "user.name=Teste",
        "-c",
        "user.email=t@t",
        "commit",
        "-qm",
        "base",
        "--allow-empty",
    ]);
    let main_head = git(&["rev-parse", "HEAD"]);
    let main_branch = git(&["branch", "--show-current"]);
    std::fs::write(repo.join("somente-na-principal.txt"), "preservar").unwrap();
    let spawn = || {
        support::spawn_with_ui(
            Command::new(daemon)
                .env("HOME", root)
                .env("XDG_CONFIG_HOME", root.join("c"))
                .env("XDG_DATA_HOME", root.join("d"))
                .env("XDG_STATE_HOME", root.join("s"))
                .env("XDG_RUNTIME_DIR", root.join("r"))
                .env("FLUX_TEST_CODE_WORKTREE", "1"),
        )
    };
    let (child, stream) = spawn();
    let process = Daemon(child);
    let mut app = Client { stream, id: 0 };
    app.call("project.add", json!({"path":repo}));
    let workspace = app.call("workspace.list", json!({}))[0]["id"].clone();
    let parent = app.call(
        "acp.thread_create",
        json!({"workspace_id":workspace,"provider_id":"stub"}),
    )["id"]
        .clone();
    let bot = app.call(
        "acp.bot_create",
        json!({"parent_thread_id":parent,"name":"Código","instructions":"Perfil de teste"}),
    )["id"]
        .clone();
    let input = json!({"thread_id":bot,"action":"code_run","request_key":"codigo-1","task":"Entregue um arquivo na worktree"});
    let mut public = Client::connect(&root.join("r/flux/daemon.sock"));
    assert!(public.request("acp.bot_work_action", input.clone())["error"].is_object());
    let started = app.call("acp.bot_work_action", input.clone());
    assert_eq!(started["code_runs"].as_array().unwrap().len(), 1);
    let task = started["code_runs"][0]["task_id"].clone();
    let settled = (0..200)
        .find_map(|_| {
            let status = app.call("acp.task_status", json!({"task_id":task}));
            if status["status"] == "working" {
                thread::sleep(Duration::from_millis(25));
                None
            } else {
                Some(status)
            }
        })
        .expect("execução isolada terminou");
    assert_eq!(settled["status"], "completed", "{settled}");
    let branch = settled["worktree_branch"].as_str().unwrap();
    assert_eq!(
        settled["worktree_commit"],
        git(&["rev-parse", &format!("refs/heads/{branch}")])
    );
    assert_eq!(
        git(&["show", &format!("{branch}:entrega.txt")]),
        "Entregue na worktree"
    );
    assert_eq!(git(&["rev-parse", "HEAD"]), main_head);
    assert_eq!(git(&["branch", "--show-current"]), main_branch);
    assert!(!repo.join("entrega.txt").exists());
    assert_eq!(
        std::fs::read_to_string(repo.join("somente-na-principal.txt")).unwrap(),
        "preservar"
    );
    let path = Path::new(settled["worktree_path"].as_str().unwrap());
    assert!(path.join("entrega.txt").exists());
    drop(app);
    drop(process);
    let (child, stream) = spawn();
    let _process = Daemon(child);
    let mut app = Client { stream, id: 0 };
    let retried = app.call("acp.bot_work_action", input);
    assert_eq!(retried["code_runs"].as_array().unwrap().len(), 1);
    assert_eq!(retried["code_runs"][0]["task_id"], task);
    assert_eq!(
        retried["code_runs"][0]["worktree_commit"],
        settled["worktree_commit"]
    );
}

#[test]
fn worktree_cleanup_preserves_local_changes_and_failure_removes_clean() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = Path::new(env!("CARGO_BIN_EXE_flux-daemon"));
    let mock = daemon.with_file_name("examples").join("mock_agent");
    assert!(mock.is_file(), "compile o exemplo mock_agent");
    let config = dir.path().join("c/flux");
    std::fs::create_dir_all(&config).unwrap();
    let toml = format!(
        "[acp.providers.clean]\ncommand = [{mock:?}, \"--script\"]\n\
         [acp.providers.dirty]\ncommand = [{mock:?}, \"--script\", \"--touch=local.txt\"]\n\
         [acp.providers.quota]\ncommand = [{mock:?}, \"--script\", \"--quota\"]\n"
    );
    std::fs::write(config.join("config.toml"), toml).unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    for args in [
        &["init", "-q"][..],
        &["config", "user.email", "t@t"],
        &["config", "user.name", "t"],
        &["commit", "-q", "--allow-empty", "-m", "init"],
    ] {
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    let (child, stream) = support::spawn_with_ui(
        Command::new(daemon)
            .env("HOME", dir.path())
            .env("XDG_CONFIG_HOME", dir.path().join("c"))
            .env("XDG_DATA_HOME", dir.path().join("d"))
            .env("XDG_STATE_HOME", dir.path().join("s"))
            .env("XDG_RUNTIME_DIR", dir.path().join("r")),
    );
    let _daemon = Daemon(child);
    let mut app = Client { stream, id: 0 };
    app.call("project.add", json!({"path": repo}));
    let workspace = app.call("workspace.list", json!({}))[0]["id"].clone();
    let parent = app.call(
        "acp.thread_create",
        json!({"workspace_id": workspace, "provider_id": "clean"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let delegate = |app: &mut Client, provider: &str| {
        app.call(
            "acp.delegate_task",
            json!({
                "parent_thread_id": parent,
                "task": "Tarefa",
                "provider": provider,
                "isolation": "worktree",
                "mode": "wait"
            }),
        )
    };
    let clean = delegate(&mut app, "clean");
    assert_eq!(clean["status"], "completed", "{clean}");
    let clean_path = clean["worktree_path"].as_str().unwrap().to_owned();
    assert!(!Path::new(&clean_path).exists(), "{clean_path}");

    let dirty = delegate(&mut app, "dirty");
    assert_eq!(dirty["status"], "completed", "{dirty}");
    let dirty_path = std::path::PathBuf::from(dirty["worktree_path"].as_str().unwrap());
    assert!(
        dirty_path.join("local.txt").is_file(),
        "alterações locais preservadas em {dirty_path:?}"
    );

    let failed = delegate(&mut app, "quota");
    assert_eq!(failed["status"], "failed", "{failed}");
    let failed_path = failed["worktree_path"].as_str().unwrap().to_owned();
    assert!(!Path::new(&failed_path).exists(), "{failed_path}");
}

#[test]
fn shared_subagents_queue_in_the_same_folder_without_deadlock() {
    let dir = tempfile::tempdir().unwrap();
    let (daemon, socket, _ui) = spawn_daemon(dir.path());
    drop(daemon);
    std::fs::remove_file(&socket).ok();
    let bin = Path::new(env!("CARGO_BIN_EXE_flux-daemon"));
    let mock = bin.with_file_name("examples").join("mock_agent");
    let toml = format!("[acp.providers.mock]\ncommand = [{mock:?}, \"--delay=300\"]\n");
    std::fs::write(dir.path().join("c/flux/config.toml"), toml).unwrap();
    let (child, stream) = support::spawn_with_ui(
        Command::new(bin)
            .env("HOME", dir.path())
            .env("XDG_CONFIG_HOME", dir.path().join("c"))
            .env("XDG_DATA_HOME", dir.path().join("d"))
            .env("XDG_STATE_HOME", dir.path().join("s"))
            .env("XDG_RUNTIME_DIR", dir.path().join("r")),
    );
    let _daemon = Daemon(child);
    let mut app = Client { stream, id: 0 };
    app.call("project.add", json!({"path": dir.path().join("repo")}));
    let workspace = app.call("workspace.list", json!({}))[0]["id"].clone();
    let parent = app.call(
        "acp.thread_create",
        json!({"workspace_id": workspace, "provider_id": "mock"}),
    )["id"]
        .clone();
    let tasks: Vec<Value> = ["um", "dois", "três"]
        .iter()
        .map(|task| {
            app.call(
                "acp.delegate_task",
                json!({"parent_thread_id": parent, "task": task, "provider": "mock", "mode": "async"}),
            )["task_id"]
                .clone()
        })
        .collect();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let states: Vec<Value> = tasks
            .iter()
            .map(|id| app.call("acp.task_status", json!({"task_id": id}))["status"].clone())
            .collect();
        if states.iter().all(|s| s == "completed") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "subagentes travados: {states:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[test]
fn rewinding_drops_the_message_and_everything_after_it() {
    use std::os::fd::AsRawFd;
    let dir = tempfile::tempdir().unwrap();
    // O primeiro daemon só prepara a configuração; o segundo herda o canal da interface.
    let (daemon, socket, _ui) = spawn_daemon(dir.path());
    drop(daemon);
    std::fs::remove_file(&socket).ok();
    // Com `--delay`, o agente de teste responde sem pedir aprovação.
    let mock = Path::new(env!("CARGO_BIN_EXE_flux-daemon")).with_file_name("examples");
    let toml = format!(
        "[acp.providers.mock]\ncommand = [{:?}, \"--delay=1\"]\n",
        mock.join("mock_agent")
    );
    std::fs::write(dir.path().join("c/flux/config.toml"), toml).unwrap();
    let (ui, child_socket) = UnixStream::pair().unwrap();
    ui.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let fd = child_socket.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    assert_eq!(
        unsafe { libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) },
        0
    );
    let _daemon = Daemon(
        Command::new(env!("CARGO_BIN_EXE_flux-daemon"))
            .args(["--ui-fd", &fd.to_string()])
            .env("HOME", dir.path())
            .env("XDG_CONFIG_HOME", dir.path().join("c"))
            .env("XDG_DATA_HOME", dir.path().join("d"))
            .env("XDG_STATE_HOME", dir.path().join("s"))
            .env("XDG_RUNTIME_DIR", dir.path().join("r"))
            .spawn()
            .unwrap(),
    );
    drop(child_socket);
    let mut ordinary = Client::connect(&socket);
    let mut app = Client { stream: ui, id: 0 };
    let repo = dir.path().join("repo");
    app.call("project.add", json!({"path": repo}));
    let workspace = app.call("workspace.list", json!({}))[0]["id"].clone();
    let thread = app.call(
        "acp.thread_create",
        json!({"workspace_id": workspace, "provider_id": "mock"}),
    )["id"]
        .clone();
    let say = |app: &mut Client, text: &str| {
        let mut prompt = json!({"thread_id": thread, "text": text});
        if text == "segunda" {
            let file = repo.join("anexo.txt");
            std::fs::write(&file, "x").unwrap();
            prompt["attachments"] = json!([{
                "id": "a1", "label": "anexo.txt", "kind": "file",
                "path": file, "mime_type": "text/plain", "size_bytes": 1
            }]);
        }
        app.call("acp.prompt", prompt);
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            let history = app.call("acp.thread_history", json!({"thread_id": thread}));
            let turns = history["turns"].as_array().unwrap();
            if turns
                .last()
                .is_some_and(|t| t["prompt"] == text && t["status"] != "running")
            {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "sem fim: {turns:?}");
            thread::sleep(Duration::from_millis(50));
        }
    };
    say(&mut app, "primeira");
    std::fs::write(repo.join("antes.txt"), "fica").unwrap();
    say(&mut app, "segunda");
    std::fs::write(repo.join("depois.txt"), "sai").unwrap();

    let params = json!({"thread_id": thread, "turn": 2});
    let refused = ordinary.request("acp.thread_rewind", params.clone());
    assert!(refused.get("error").is_some(), "{refused}");
    let rewound = app.call("acp.thread_rewind", params);
    assert_eq!(rewound["prompt"], "segunda");
    assert_eq!(rewound["attachments"][0]["label"], "anexo.txt");
    let history = app.call("acp.thread_history", json!({"thread_id": thread}));
    assert_eq!(history["turns"].as_array().unwrap().len(), 1);
    assert!(
        history["events"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["turn"] == 1)
    );
    assert!(repo.join("antes.txt").exists());
    assert!(!repo.join("depois.txt").exists());
    // A conversa continua de onde voltou.
    say(&mut app, "terceira");
}

#[test]
fn a_visual_lands_in_the_running_answer() {
    use std::os::fd::AsRawFd;
    let dir = tempfile::tempdir().unwrap();
    // O primeiro daemon só prepara a configuração; o segundo herda o canal da interface.
    let (daemon, socket, _ui) = spawn_daemon(dir.path());
    drop(daemon);
    std::fs::remove_file(&socket).ok();
    // O atraso mantém o turno aberto enquanto o desenho chega.
    let mock = Path::new(env!("CARGO_BIN_EXE_flux-daemon")).with_file_name("examples");
    let toml = format!(
        "[acp.providers.mock]\ncommand = [{:?}, \"--delay=3000\"]\n",
        mock.join("mock_agent")
    );
    std::fs::write(dir.path().join("c/flux/config.toml"), toml).unwrap();
    let (ui, child_socket) = UnixStream::pair().unwrap();
    ui.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let fd = child_socket.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    assert_eq!(
        unsafe { libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) },
        0
    );
    let _daemon = Daemon(
        Command::new(env!("CARGO_BIN_EXE_flux-daemon"))
            .args(["--ui-fd", &fd.to_string()])
            .env("HOME", dir.path())
            .env("XDG_CONFIG_HOME", dir.path().join("c"))
            .env("XDG_DATA_HOME", dir.path().join("d"))
            .env("XDG_STATE_HOME", dir.path().join("s"))
            .env("XDG_RUNTIME_DIR", dir.path().join("r"))
            .spawn()
            .unwrap(),
    );
    drop(child_socket);
    let mut ordinary = Client::connect(&socket);
    let mut app = Client { stream: ui, id: 0 };
    app.call("project.add", json!({"path": dir.path().join("repo")}));
    let workspace = app.call("workspace.list", json!({}))[0]["id"].clone();
    let thread = app.call(
        "acp.thread_create",
        json!({"workspace_id": workspace, "provider_id": "mock"}),
    )["id"]
        .clone();
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"></svg>"#;
    let params = json!({"thread_id": thread, "title": "Fluxo", "svg": svg});
    let idle = ordinary.request("acp.show_visual", params.clone());
    assert!(idle.get("error").is_some(), "{idle}");
    app.call(
        "acp.prompt",
        json!({"thread_id": thread, "text": "desenhe"}),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while ordinary
        .request("acp.show_visual", params.clone())
        .get("error")
        .is_some()
    {
        assert!(std::time::Instant::now() < deadline);
        thread::sleep(Duration::from_millis(50));
    }
    let bad = ordinary.request(
        "acp.show_visual",
        json!({"thread_id": thread, "title": "x", "svg": "<html></html>"}),
    );
    assert!(bad.get("error").is_some(), "{bad}");
    let history = app.call("acp.thread_history", json!({"thread_id": thread}));
    assert!(
        history["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "visual" && e["data"]["svg"] == svg)
    );

    // O mesmo turno aceita itens fixados; dispensados, saem do histórico.
    let pin = |kind: &str, value: &str| json!({"thread_id": thread, "kind": kind, "value": value});
    for (kind, value) in [
        ("command", "ls\nrm -rf x"),
        ("url", "file:///etc/passwd"),
        ("file", "../fora"),
    ] {
        let refused = ordinary.request("acp.pin", pin(kind, value));
        assert!(refused.get("error").is_some(), "{refused}");
    }
    let pinned = ordinary.request("acp.pin", pin("url", "http://localhost:3000"));
    assert!(pinned.get("error").is_none(), "{pinned}");
    let pins = |app: &mut Client| {
        app.call("acp.thread_history", json!({"thread_id": thread}))["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "pin")
            .count()
    };
    assert_eq!(pins(&mut app), 1);
    app.call("acp.unpin", pin("url", "http://localhost:3000"));
    assert_eq!(pins(&mut app), 0);
}

#[test]
fn only_the_app_decides_permissions_unless_everything_is_allowed() {
    use std::os::fd::AsRawFd;
    let dir = tempfile::tempdir().unwrap();
    // O primeiro daemon só prepara a configuração; o segundo herda o canal da interface.
    let (daemon, socket, _ui) = spawn_daemon(dir.path());
    drop(daemon);
    std::fs::remove_file(&socket).ok();
    let mock = Path::new(env!("CARGO_BIN_EXE_flux-daemon")).with_file_name("examples");
    let toml = format!(
        "[acp.providers.mock]\ncommand = [{:?}, \"--delay=3000\"]\n",
        mock.join("mock_agent")
    );
    std::fs::write(dir.path().join("c/flux/config.toml"), toml).unwrap();
    let (ui, child_socket) = UnixStream::pair().unwrap();
    ui.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let fd = child_socket.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    assert_eq!(
        unsafe { libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) },
        0
    );
    let _daemon = Daemon(
        Command::new(env!("CARGO_BIN_EXE_flux-daemon"))
            .args(["--ui-fd", &fd.to_string()])
            .env("HOME", dir.path())
            .env("XDG_CONFIG_HOME", dir.path().join("c"))
            .env("XDG_DATA_HOME", dir.path().join("d"))
            .env("XDG_STATE_HOME", dir.path().join("s"))
            .env("XDG_RUNTIME_DIR", dir.path().join("r"))
            .spawn()
            .unwrap(),
    );
    drop(child_socket);
    let mut ordinary = Client::connect(&socket);
    let mut app = Client { stream: ui, id: 0 };
    app.call("project.add", json!({"path": dir.path().join("repo")}));
    let workspace = app.call("workspace.list", json!({}))[0]["id"].clone();
    let thread = app.call(
        "acp.thread_create",
        json!({"workspace_id": workspace, "provider_id": "mock"}),
    )["id"]
        .clone();
    let mode = |mode: &str| json!({"thread_id": thread, "mode": mode});
    app.call("acp.set_mode", mode("ask"));
    // Com o app conectado, outro processo não afrouxa o modo, não aprova nem apaga.
    for (method, params) in [
        ("acp.set_mode", mode("autonomous")),
        (
            "acp.resolve_permission",
            json!({"thread_id": thread, "request_id": 1, "decision": "approve"}),
        ),
        ("acp.thread_delete", json!({"thread_id": thread})),
        ("orchestrator.delete", json!({"id": "x"})),
    ] {
        let refused = ordinary.request(method, params);
        let message = refused["error"].to_string();
        assert!(
            message.contains("Flux app") || message.contains("aplicativo do Flux"),
            "{method}: {refused}"
        );
    }
    // "Permitir tudo" é autorização já dada: nada muda para essa conversa.
    app.call("acp.set_mode", mode("autonomous"));
    let allowed = ordinary.request("acp.set_mode", mode("ask"));
    assert!(allowed.get("error").is_none(), "{allowed}");
}
