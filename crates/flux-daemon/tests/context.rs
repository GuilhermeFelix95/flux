use std::{
    os::unix::net::UnixStream,
    path::Path,
    process::{Child, Command},
    thread,
    time::Duration,
};

use flux_protocol::{read_frame, write_frame};
use serde_json::{Value, json};

struct Daemon {
    child: Child,
    stream: UnixStream,
    id: u64,
    events: Vec<Value>,
    workspace: Value,
    dir: tempfile::TempDir,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Daemon {
    /// Daemon isolado; `providers` são os argumentos do agente de mentira de cada um.
    fn start(providers: &[(&str, &[&str])], reserve: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let daemon = Path::new(env!("CARGO_BIN_EXE_flux-daemon"));
        let mock = daemon.with_file_name("examples").join("mock_agent");
        assert!(mock.is_file(), "compile o exemplo mock_agent");
        let mut toml = String::new();
        for (name, args) in providers {
            let mut command = vec![mock.to_str().unwrap().to_owned()];
            command.extend(args.iter().map(|a| a.to_string()));
            command.push(format!("--log={}", dir.path().join(name).display()));
            toml.push_str(&format!("[acp.providers.{name}]\ncommand = {command:?}\n"));
        }
        toml.push_str(reserve);
        std::fs::create_dir_all(dir.path().join("c/flux")).unwrap();
        std::fs::write(dir.path().join("c/flux/config.toml"), toml).unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let init = Command::new("git")
            .current_dir(&repo)
            .args(["init", "-q"])
            .status();
        assert!(init.unwrap().success());
        let child = Command::new(daemon)
            .env("HOME", dir.path())
            .env("XDG_CONFIG_HOME", dir.path().join("c"))
            .env("XDG_DATA_HOME", dir.path().join("d"))
            .env("XDG_STATE_HOME", dir.path().join("s"))
            .env("XDG_RUNTIME_DIR", dir.path().join("r"))
            .spawn()
            .unwrap();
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
        let mut this = Self {
            child,
            stream,
            id: 0,
            events: Vec::new(),
            workspace: Value::Null,
            dir,
        };
        this.call("project.add", json!({"path": repo}));
        this.workspace = this.call("workspace.list", json!({}))[0]["id"].clone();
        this
    }

    fn read(&mut self) -> Value {
        serde_json::from_slice(&read_frame(&mut self.stream).unwrap()).unwrap()
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let request = json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params});
        write_frame(&mut self.stream, request.to_string().as_bytes()).unwrap();
        loop {
            let message = self.read();
            if message["id"] == self.id {
                assert!(message.get("error").is_none(), "{method}: {message}");
                return message["result"].clone();
            }
            self.events.push(message["params"].clone());
        }
    }

    fn event(&mut self, kind: &str) -> Value {
        loop {
            if let Some(at) = self.events.iter().position(|e| e["kind"] == kind) {
                return self.events.drain(..=at).next_back().unwrap();
            }
            let message = self.read();
            self.events.push(message["params"].clone());
        }
    }

    fn thread(&mut self) -> Value {
        let params = json!({"workspace_id": self.workspace, "provider_id": "mock"});
        let thread = self.call("acp.thread_create", params)["id"].clone();
        self.call("acp.thread_history", json!({"thread_id": thread}));
        thread
    }

    fn turn(&mut self, thread: &Value, text: &str) -> Value {
        self.call("acp.prompt", json!({"thread_id": thread, "text": text}));
        self.event("turn_finished")["data"]["status"].clone()
    }

    fn prompts(&self, provider: &str) -> Vec<Value> {
        std::fs::read_to_string(self.dir.path().join(provider))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn history(&mut self, thread: &Value) -> Value {
        self.call("acp.thread_history", json!({"thread_id": thread}))
    }
}

fn notices(history: &Value) -> Vec<String> {
    history["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "notice")
        .map(|e| e["data"]["message"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn native_compaction_runs_before_the_turn_when_advertised() {
    let mut daemon = Daemon::start(&[("mock", &["--compact", "--usage=180000/200000"])], "");
    let thread = daemon.thread();
    assert_eq!(daemon.turn(&thread, "primeiro"), "completed");
    assert_eq!(daemon.turn(&thread, "segundo"), "completed");
    let prompts = daemon.prompts("mock");
    let texts: Vec<&str> = prompts
        .iter()
        .map(|p| p["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, ["primeiro", "/compact", "segundo"]);
    assert!(prompts.iter().all(|p| p["session"] == "mock-session-1"));
    let history = daemon.history(&thread);
    assert!(
        notices(&history)[0].contains("compactação nativa"),
        "{history}"
    );
    // A resposta da compactação não entra no turno.
    let answers: Vec<&str> = history["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "message" && e["turn"] == 2)
        .map(|e| e["data"]["text"].as_str().unwrap())
        .collect();
    assert_eq!(answers, ["ok"]);
}

#[test]
fn without_compaction_a_summary_opens_a_new_session_and_keeps_history() {
    let mut daemon = Daemon::start(&[("mock", &["--usage=390000/1000000"])], "");
    let thread = daemon.thread();
    daemon.turn(&thread, "primeiro");
    assert_eq!(daemon.turn(&thread, "segundo"), "completed");
    let prompts = daemon.prompts("mock");
    assert_eq!(prompts.len(), 3, "{prompts:?}");
    assert_eq!(prompts[1]["session"], "mock-session-1");
    assert_eq!(prompts[2]["session"], "mock-session-2");
    let wire = prompts[2]["text"].as_str().unwrap();
    assert!(wire.contains("RESUMO-DO-AGENTE") && wire.contains("User: primeiro"));
    assert!(wire.ends_with("segundo"));
    let history = daemon.history(&thread);
    assert!(notices(&history)[0].contains("Nova sessão"), "{history}");
    assert_eq!(history["turns"].as_array().unwrap().len(), 2);
}

#[test]
fn unknown_usage_is_estimated_with_a_warning() {
    let mut daemon = Daemon::start(&[("mock", &["--script"])], "");
    let thread = daemon.thread();
    daemon.turn(&thread, &"a".repeat(1_400_000));
    daemon.turn(&thread, "segundo");
    let history = daemon.history(&thread);
    assert!(
        notices(&history)[0].contains("estimado"),
        "{:?}",
        notices(&history)
    );
    // A estimativa recomeça na sessão nova: o turno seguinte não age de novo.
    daemon.turn(&thread, "terceiro");
    assert_eq!(notices(&daemon.history(&thread)).len(), 1);
}

#[test]
fn quota_switches_to_the_approved_reserve_and_resends() {
    let mut daemon = Daemon::start(
        &[("mock", &["--quota"]), ("backup", &["--script"])],
        "[acp.reserve]\nprovider = \"backup\"\nmodel = \"smart\"\n",
    );
    let thread = daemon.thread();
    assert_eq!(daemon.turn(&thread, "tarefa"), "error");
    assert_eq!(daemon.event("turn_finished")["data"]["status"], "completed");
    let backup = daemon.prompts("backup");
    assert_eq!(backup[0]["model"], "smart");
    assert!(backup[0]["text"].as_str().unwrap().contains("User: tarefa"));
    let history = daemon.history(&thread);
    assert_eq!(history["thread"]["provider_id"], "backup");
    assert_eq!(history["turns"].as_array().unwrap().len(), 2);
    let notice = &notices(&history)[0];
    assert!(
        notice.contains("Cota esgotada") && notice.contains("backup/smart"),
        "{notice}"
    );
}

#[test]
fn failing_reserve_does_not_bounce_back() {
    let mut daemon = Daemon::start(
        &[("mock", &["--quota"]), ("backup", &["--quota"])],
        "[acp.reserve]\nprovider = \"backup\"\n",
    );
    let thread = daemon.thread();
    daemon.turn(&thread, "tarefa");
    assert_eq!(daemon.event("turn_finished")["data"]["status"], "error");
    let history = daemon.history(&thread);
    assert_eq!(daemon.prompts("mock").len(), 1);
    assert_eq!(daemon.prompts("backup").len(), 1);
    assert!(
        notices(&history)
            .last()
            .unwrap()
            .contains("também no modelo reserva")
    );
}

#[test]
fn without_an_approved_reserve_nothing_switches() {
    let mut daemon = Daemon::start(&[("mock", &["--quota"]), ("backup", &["--script"])], "");
    let thread = daemon.thread();
    assert_eq!(daemon.turn(&thread, "tarefa"), "error");
    let history = daemon.history(&thread);
    assert_eq!(history["thread"]["provider_id"], "mock");
    assert!(daemon.prompts("backup").is_empty());
}

/// Delega, depois retoma a mesma sessão; devolve o id da conversa retomada.
fn delegate_and_resume(daemon: &mut Daemon) -> (Value, Value) {
    let parent = daemon.thread();
    let params = json!({"parent_thread_id": parent, "task": "primeira", "provider": "mock"});
    let first = daemon.call("acp.delegate_task", params);
    assert_eq!(first["status"], "completed", "{first}");
    let params = json!({"parent_thread_id": parent, "task": "segunda", "provider": "mock",
                        "resume_task_id": first["task_id"]});
    let second = daemon.call("acp.delegate_task", params);
    assert_eq!(second["status"], "completed", "{second}");
    (first, second)
}

#[test]
fn resumed_delegation_compacts_natively_and_ignores_the_replayed_history() {
    let mut daemon = Daemon::start(
        &[("mock", &["--load", "--compact", "--usage=180000/200000"])],
        "",
    );
    let (_, second) = delegate_and_resume(&mut daemon);
    let prompts = daemon.prompts("mock");
    let texts: Vec<&str> = prompts
        .iter()
        .map(|p| p["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, ["primeira", "/compact", "segunda"]);
    assert_eq!(second["summary"], "ok", "{second}");
    assert_eq!(second["provider"], "mock");
}

#[test]
fn resumed_delegation_without_compaction_keeps_the_previous_task_in_the_new_session() {
    let mut daemon = Daemon::start(&[("mock", &["--load", "--usage=180000/200000"])], "");
    let (_, second) = delegate_and_resume(&mut daemon);
    let prompts = daemon.prompts("mock");
    assert_eq!(prompts.len(), 3, "{prompts:?}");
    assert_ne!(prompts[2]["session"], prompts[1]["session"]);
    let wire = prompts[2]["text"].as_str().unwrap();
    assert!(
        wire.contains("RESUMO-DO-AGENTE") && wire.contains("User: primeira"),
        "{wire}"
    );
    assert!(wire.ends_with("segunda"));
    assert_eq!(second["summary"], "ok");
    let history = daemon.history(&second["child_thread_id"].clone());
    assert!(notices(&history)[0].contains("Nova sessão"), "{history}");
}

#[test]
fn oversized_single_task_is_split_across_prompts_with_notice() {
    let mut daemon = Daemon::start(&[("mock", &["--script"])], "");
    let thread = daemon.thread();
    let task = "x".repeat(1_700_000);
    assert_eq!(daemon.turn(&thread, &task), "completed");
    let prompts = daemon.prompts("mock");
    assert!(prompts.len() >= 2, "{} prompts", prompts.len());
    let joined: String = prompts
        .iter()
        .map(|p| p["text"].as_str().unwrap())
        .collect();
    assert_eq!(joined.matches('x').count(), task.len());
    assert!(
        prompts[1]["text"]
            .as_str()
            .unwrap()
            .starts_with("[Parte 2/")
    );
    let history = daemon.history(&thread);
    assert!(
        notices(&history).iter().any(|n| n.contains("dividida")),
        "{:?}",
        notices(&history)
    );
    assert_eq!(history["turns"][0]["prompt"].as_str().unwrap(), task);
}

#[test]
fn context_ceiling_interrupts_the_running_turn() {
    let mut daemon = Daemon::start(&[("mock", &["--script", "--usage=400000/400000"])], "");
    let thread = daemon.thread();
    assert_eq!(daemon.turn(&thread, "tarefa"), "error");
    let history = daemon.history(&thread);
    assert!(
        notices(&history).iter().any(|n| n.contains("Teto rígido")),
        "{:?}",
        notices(&history)
    );
}

#[test]
fn subagent_quota_uses_same_provider_reserve_model() {
    let marker_dir = tempfile::tempdir().unwrap();
    let marker = format!("--quota-once={}", marker_dir.path().join("q").display());
    let args = vec!["--script", marker.as_str()];
    let mut daemon = Daemon::start(
        &[("mock", args.as_slice())],
        "[acp.reserve]\nprovider = \"mock\"\nmodel = \"smart\"\n",
    );
    let parent = daemon.thread();
    let params = json!({
        "parent_thread_id": parent,
        "task": "tarefa com cota",
        "provider": "mock",
        "mode": "wait"
    });
    let run = daemon.call("acp.delegate_task", params);
    assert_eq!(run["status"], "completed", "{run}");
    assert_eq!(run["provider"], "mock", "{run}");
    assert_eq!(run["model"], "smart", "{run}");
    let history = daemon.history(&run["child_thread_id"].clone());
    assert!(
        notices(&history)
            .iter()
            .any(|n| n.contains("modelo reserva")),
        "{:?}",
        notices(&history)
    );
}
