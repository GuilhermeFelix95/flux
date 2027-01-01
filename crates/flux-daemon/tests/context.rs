mod support;

use std::{
    os::unix::net::UnixStream,
    path::Path,
    process::{Child, Command},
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
        let (child, stream) = support::spawn_with_ui(
            Command::new(daemon)
                .env("HOME", dir.path())
                .env("XDG_CONFIG_HOME", dir.path().join("c"))
                .env("XDG_DATA_HOME", dir.path().join("d"))
                .env("XDG_STATE_HOME", dir.path().join("s"))
                .env("XDG_RUNTIME_DIR", dir.path().join("r")),
        );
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
fn user_conversations_are_never_compacted_or_interrupted_by_flux() {
    let mut daemon = Daemon::start(&[("mock", &["--compact", "--usage=900000/1000000"])], "");
    let thread = daemon.thread();
    assert_eq!(daemon.turn(&thread, "primeiro"), "completed");
    assert_eq!(daemon.turn(&thread, "segundo"), "completed");
    let prompts = daemon.prompts("mock");
    let texts: Vec<&str> = prompts
        .iter()
        .map(|p| p["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, ["primeiro", "segundo"]);
    let history = daemon.history(&thread);
    assert!(notices(&history).is_empty(), "{history}");
    // O medidor mostra a janela inteira do modelo.
    assert_eq!(history["usage"]["size"], 1_000_000, "{history}");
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

#[test]
fn message_sent_during_a_turn_reaches_the_running_agent() {
    let mut daemon = Daemon::start(&[("mock", &["--steer"])], "");
    let thread = daemon.thread();
    daemon.call("acp.prompt", json!({"thread_id": thread, "text": "tarefa"}));
    daemon.event("message");
    daemon.call(
        "acp.prompt",
        json!({"thread_id": thread, "text": "inclua isto"}),
    );
    assert_eq!(daemon.event("steer")["data"]["text"], "inclua isto");
    assert_eq!(daemon.event("turn_finished")["data"]["status"], "completed");
    let history = daemon.history(&thread);
    // Mesmo turno: nada ficou na fila nem abriu outro.
    assert_eq!(history["turns"].as_array().unwrap().len(), 1, "{history}");
    assert!(history["queued_prompts"].as_array().unwrap().is_empty());
    let answer: String = history["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "message")
        .map(|e| e["data"]["text"].as_str().unwrap())
        .collect();
    // O agente recebe a mensagem com a instrução de decidir entre agora e a fila.
    assert!(answer.contains("recebi: inclua isto"), "{answer}");
    assert!(answer.contains("flux_queue_message"), "{answer}");
}

#[test]
fn the_agent_can_send_a_received_message_back_to_the_queue() {
    let mut daemon = Daemon::start(&[("mock", &["--steer"])], "");
    let thread = daemon.thread();
    daemon.call("acp.prompt", json!({"thread_id": thread, "text": "tarefa"}));
    daemon.event("message");
    let outra = json!({"thread_id": thread, "text": "outra tarefa"});
    daemon.call("acp.prompt", outra);
    let id = daemon.event("queue_updated")["data"]["items"][0]["id"].clone();
    assert_eq!(daemon.event("turn_finished")["data"]["status"], "completed");
    let params = json!({"thread_id": thread, "message_id": id});
    daemon.call("acp.queue_message", params);
    // Sem turno em curso, a mensagem devolvida abre o dela.
    daemon.event("message");
    let history = daemon.history(&thread);
    assert_eq!(history["turns"][1]["prompt"], "outra tarefa", "{history}");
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
fn context_ceiling_interrupts_only_subagents() {
    let mut daemon = Daemon::start(&[("mock", &["--script", "--usage=400000/1000000"])], "");
    let parent = daemon.thread();
    assert_eq!(daemon.turn(&parent, "conversa"), "completed");
    let params = json!({"parent_thread_id": parent, "task": "tarefa", "provider": "mock"});
    let run = daemon.call("acp.delegate_task", params);
    assert_ne!(run["status"], "completed", "{run}");
    let history = daemon.history(&run["child_thread_id"].clone());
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

#[test]
fn mentioning_the_neo_browser_grants_it_in_any_conversation() {
    let mut daemon = Daemon::start(&[("mock", &["--script"])], "");
    let thread = daemon.thread();
    daemon.turn(&thread, "primeiro");
    daemon.turn(&thread, "use o @browseros-neo");
    daemon.turn(&thread, "pode publicar");
    let prompts = daemon.prompts("mock");
    let has_neo = |i: usize| {
        let mcp = prompts[i]["mcp"].as_array().unwrap();
        let tools = mcp.iter().any(|name| name == "browseros-neo");
        let told = prompts[i]["text"]
            .as_str()
            .unwrap()
            .contains("BrowserOS neo, o navegador dele");
        assert_eq!(tools, told, "{}", prompts[i]);
        tools
    };
    assert_eq!([has_neo(0), has_neo(1), has_neo(2)], [false, true, true]);
}

#[test]
fn computer_access_lasts_one_request_unless_turned_on_in_settings() {
    let mut daemon = Daemon::start(&[("mock", &[])], "");
    let thread = daemon.thread();
    for text in ["abra o editor @computer", "agora responda"] {
        assert_eq!(daemon.turn(&thread, text), "completed");
    }
    daemon.call("computer.always_set", json!({"always": true}));
    assert_eq!(daemon.turn(&thread, "outra"), "completed");
    daemon.call("computer.always_set", json!({"always": false}));
    assert_eq!(daemon.turn(&thread, "mais uma"), "completed");

    let prompts = daemon.prompts("mock");
    let sent: Vec<&str> = prompts
        .iter()
        .map(|p| p["text"].as_str().unwrap())
        .collect();
    assert!(sent[0].contains("liberou neste pedido"), "{}", sent[0]);
    assert!(!sent[1].contains("flux_computer_context"), "{}", sent[1]);
    assert!(sent[2].contains("ativado nas configurações"), "{}", sent[2]);
    assert!(!sent[3].contains("flux_computer_context"), "{}", sent[3]);
}
