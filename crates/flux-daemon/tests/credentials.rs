use std::{
    fs,
    os::unix::{io::AsRawFd, net::UnixStream},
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
    fn from_stream(stream: UnixStream) -> Self {
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        Self { stream, id: 0 }
    }

    fn connect(socket: &Path) -> Self {
        let stream = (0..200)
            .find_map(|_| {
                thread::sleep(Duration::from_millis(25));
                UnixStream::connect(socket).ok()
            })
            .expect("daemon não abriu o socket");
        Self::from_stream(stream)
    }

    fn call_raw(&mut self, method: &str, params: Value) -> Value {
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
        let message = self.call_raw(method, params);
        assert!(message.get("error").is_none(), "{method}: {message}");
        message["result"].clone()
    }
}

fn spawn_daemon_with_ui(dir: &Path) -> (Daemon, std::path::PathBuf, Client) {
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
    fs::write(repo.join("README.md"), "init\n").unwrap();
    assert!(
        Command::new("git")
            .current_dir(&repo)
            .args(["add", "README.md"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("git")
            .current_dir(&repo)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-q",
                "-m",
                "init",
            ])
            .status()
            .unwrap()
            .success()
    );

    let (ui_end, daemon_end) = UnixStream::pair().unwrap();
    let daemon_fd = daemon_end.as_raw_fd();
    let flags = unsafe { libc::fcntl(daemon_fd, libc::F_GETFD) };
    assert!(flags >= 0);
    unsafe {
        libc::fcntl(daemon_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
    }

    let child = Daemon(
        Command::new(daemon)
            .args(["--ui-fd", &daemon_fd.to_string()])
            .env("HOME", dir)
            .env("XDG_CONFIG_HOME", dir.join("c"))
            .env("XDG_DATA_HOME", dir.join("d"))
            .env("XDG_STATE_HOME", dir.join("s"))
            .env("XDG_RUNTIME_DIR", dir.join("r"))
            .spawn()
            .unwrap(),
    );
    drop(daemon_end);
    let socket = dir.join("r/flux/daemon.sock");
    let _wait = Client::connect(&socket);
    let ui = Client::from_stream(ui_end);
    (child, socket, ui)
}

#[test]
fn inherited_ui_channel_blocks_forged_client_and_reconnect_stays_unprivileged() {
    let dir = tempfile::tempdir().unwrap();
    let (_daemon, socket, mut ui) = spawn_daemon_with_ui(dir.path());

    ui.call("project.add", json!({"path": dir.path().join("repo")}));
    let workspace = ui.call("workspace.list", json!({}))[0]["id"].clone();
    let thread_id = ui.call(
        "acp.thread_create",
        json!({"workspace_id": workspace, "provider_id": "mock"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 1. Cliente falso no socket compartilhado com hello forjado é bloqueado em tudo privilegiado.
    let mut forged = Client::connect(&socket);
    forged.call(
        "daemon.hello",
        json!({
            "protocol_version": flux_protocol::PROTOCOL_VERSION,
            "client": "flux-app"
        }),
    );
    // Assina eventos da thread pelo socket compartilhado para provar que `auth_token` não vaza.
    forged.call("acp.thread_history", json!({ "thread_id": thread_id }));
    assert!(
        forged
            .call_raw("acp.pending_credentials", json!({}))
            .get("error")
            .is_some()
    );
    assert!(
        forged
            .call_raw(
                "acp.submit_credentials",
                json!({ "request_id": "cred_x", "auth_token": "tok", "values": { "token": "s" } }),
            )
            .get("error")
            .is_some()
    );
    assert!(
        forged
            .call_raw("acp.cancel_credentials", json!({ "request_id": "cred_x" }))
            .get("error")
            .is_some(),
        "cliente não-UI não pode cancelar credenciais"
    );
    assert!(
        forged
            .call_raw("acp.approve_worktree", json!({ "thread_id": thread_id }))
            .get("error")
            .is_some()
    );

    // 2. Canal privado herdado (--ui-fd) consegue executar credenciais com arquivo 0600 e limpeza.
    let secret = "PRIVATE_FD_SECRET_42";
    let report = dir.path().join("check.txt");
    let script = format!(
        "p=\"$1\"; mode=$(stat -c '%a' \"$p\"); echo \"MODE=$mode PATH=$p ARGS=$*\" > {:?}; echo NOISE; test \"$(cat \"$p\")\" = \"{secret}\"",
        report
    );
    let s1 = socket.clone();
    let t1 = thread_id.clone();
    let h1 = thread::spawn(move || {
        let mut mcp = Client::connect(&s1);
        mcp.call(
            "acp.request_credentials",
            json!({
                "thread_id": t1,
                "purpose": "Validar canal privado herdado",
                "destination": "local-test",
                "command": ["sh", "-c", script, "--", "{{token}}"],
                "fields": [{"name": "token", "secret": true}]
            }),
        )
    });

    // Verifica que o evento `credential_opened` enviado ao assinante não-UI NÃO contém `auth_token`.
    let leaked_event = loop {
        let msg: Value = serde_json::from_slice(&read_frame(&mut forged.stream).unwrap()).unwrap();
        if msg["method"] == "acp.event" && msg["params"]["kind"] == "credential_opened" {
            break msg;
        }
    };
    assert!(
        leaked_event["params"]["data"].get("auth_token").is_none(),
        "auth_token vazou no broadcast credential_opened: {leaked_event}"
    );

    let pending = (0..100)
        .find_map(|_| {
            let list = ui.call("acp.pending_credentials", json!({}));
            if list.as_array().is_some_and(|a| !a.is_empty()) {
                Some(list)
            } else {
                thread::sleep(Duration::from_millis(20));
                None
            }
        })
        .expect("pedido não apareceu no canal herdado");
    let req_id = pending[0]["request"]["request_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let auth_token = pending[0]["auth_token"].as_str().unwrap().to_owned();

    // Mesmo com o auth_token, o cliente falso no socket compartilhado NÃO pode submeter.
    assert!(
        forged
            .call_raw(
                "acp.submit_credentials",
                json!({ "request_id": req_id, "auth_token": auth_token, "values": { "token": "evil" } }),
            )
            .get("error")
            .is_some()
    );

    // Canal herdado com token errado também é rejeitado.
    assert!(
        ui.call_raw(
            "acp.submit_credentials",
            json!({ "request_id": req_id, "auth_token": "wrong", "values": { "token": secret } }),
        )
        .get("error")
        .is_some()
    );

    // Valores não-string em `values` devem ser rejeitados estritamente sem vazar o segredo.
    let bad_values_resp = ui.call_raw(
        "acp.submit_credentials",
        json!({
            "request_id": req_id,
            "auth_token": auth_token,
            "values": { "token": "NON_STR_SECRET_77", "extra": 123 }
        }),
    );
    assert!(bad_values_resp.get("error").is_some(), "{bad_values_resp}");
    assert!(
        !bad_values_resp.to_string().contains("NON_STR_SECRET_77"),
        "erro vazou segredo: {bad_values_resp}"
    );

    ui.call(
        "acp.submit_credentials",
        json!({ "request_id": req_id, "auth_token": auth_token, "values": { "token": secret } }),
    );
    let res = h1.join().unwrap();
    assert_eq!(res["status"], "completed");
    assert!(!res.to_string().contains(secret));
    assert!(!res.to_string().contains("NOISE"));
    let report_text = fs::read_to_string(&report).unwrap();
    assert!(report_text.contains("MODE=600"));
    assert!(!report_text.contains(secret));
    let temp_path = report_text
        .split_whitespace()
        .find_map(|tok| tok.strip_prefix("PATH="))
        .unwrap();
    assert!(!Path::new(temp_path).exists());

    // 3. Aprovação de worktree vinculada ao request_id específico e uso único.
    let mut mcp = Client::connect(&socket);
    let req1 = mcp.call(
        "acp.create_followup_task",
        json!({
            "parent_thread_id": thread_id,
            "prompt": "Tarefa isolada 1",
            "mode": "wait",
            "use_worktree": true
        }),
    );
    assert_eq!(req1["pending_approval"], true);
    let r1 = req1["request"]["request_id"].as_str().unwrap().to_owned();

    let req2 = mcp.call(
        "acp.create_followup_task",
        json!({
            "parent_thread_id": thread_id,
            "prompt": "Tarefa isolada 2",
            "mode": "wait",
            "use_worktree": true
        }),
    );
    assert_eq!(req2["pending_approval"], true);
    let r2 = req2["request"]["request_id"].as_str().unwrap().to_owned();
    assert_ne!(r1, r2);

    // Cliente falso não pode listar nem aprovar r1.
    assert!(
        forged
            .call_raw("acp.pending_worktree_approvals", json!({}))
            .get("error")
            .is_some()
    );
    assert!(
        forged
            .call_raw(
                "acp.approve_worktree",
                json!({ "request_id": r1, "approved": true }),
            )
            .get("error")
            .is_some()
    );

    // UI aprova r1: cria worktree dedicada.
    let res1 = ui.call(
        "acp.approve_worktree",
        json!({ "request_id": r1, "approved": true }),
    );
    assert_eq!(res1["status"], "approved");
    assert_eq!(res1["task"]["use_worktree"], true);
    assert_ne!(res1["task"]["workspace_id"], workspace);

    // Replay de r1 (tentar reusar aprovação já consumida) é rejeitado.
    assert!(
        ui.call_raw(
            "acp.approve_worktree",
            json!({ "request_id": r1, "approved": true }),
        )
        .get("error")
        .is_some()
    );

    // UI recusa r2: não cria worktree e mantém no workspace original.
    let res2 = ui.call(
        "acp.approve_worktree",
        json!({ "request_id": r2, "approved": false }),
    );
    assert_eq!(res2["status"], "rejected");
    assert_eq!(res2["task"]["use_worktree"], false);
    assert_eq!(res2["task"]["workspace_id"], workspace);

    // 4. Reconexão após queda do canal herdado: RPCs normais funcionam, mas operações
    //    privilegiadas permanecem fail-closed mesmo com `hello` forjado.
    drop(ui);
    thread::sleep(Duration::from_millis(80));
    let mut reconnected = Client::connect(&socket);
    reconnected.call(
        "daemon.hello",
        json!({
            "protocol_version": flux_protocol::PROTOCOL_VERSION,
            "client": "flux-app"
        }),
    );
    assert!(reconnected.call("acp.thread_list", json!({})).is_array());
    assert!(
        reconnected
            .call_raw("acp.pending_credentials", json!({}))
            .get("error")
            .is_some()
    );
    assert!(
        reconnected
            .call_raw("acp.pending_worktree_approvals", json!({}))
            .get("error")
            .is_some()
    );
    assert!(
        reconnected
            .call_raw(
                "acp.approve_worktree",
                json!({ "request_id": r2, "approved": true }),
            )
            .get("error")
            .is_some()
    );
    assert!(
        reconnected
            .call_raw(
                "acp.request_credentials",
                json!({
                    "thread_id": thread_id,
                    "purpose": "Sem UI",
                    "destination": "local",
                    "command": ["true", "{{token}}"],
                    "fields": [{ "name": "token", "secret": true }]
                }),
            )
            .get("error")
            .is_some()
    );
}
