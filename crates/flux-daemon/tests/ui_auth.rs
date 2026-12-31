//! Teste IPC real exercitando `flux_client::Client::connect_as_ui_with_binary`:
//! - `--ui-fd` recebe `ClientRole::Ui` e consegue gravar.
//! - Socket público (`Unknown`) e cliente contaminado como `Mcp` são recusados.
//! - Reabertura com daemon ativo conecta sem privilégio (`privileged == false`).
//! - Após `daemon.shutdown`, nova chamada imediata a `connect_as_ui_with_binary`
//!   lida com EOF/lock transitórios sem abortar e recupera `privileged == true`.

use std::{fs, os::unix::net::UnixStream, path::Path, time::Duration};

use flux_client::Client;
use flux_protocol::{PROTOCOL_VERSION, read_frame, write_frame};
use serde_json::{Value, json};

struct RawRpc {
    stream: UnixStream,
    next_id: u64,
}

impl RawRpc {
    fn connect(sock: &Path) -> Self {
        let stream = UnixStream::connect(sock).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut rpc = Self { stream, next_id: 0 };
        rpc.call(
            "daemon.hello",
            json!({"protocol_version": PROTOCOL_VERSION}),
        )
        .unwrap();
        rpc
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        write_frame(&mut self.stream, req.to_string().as_bytes()).unwrap();
        loop {
            let mut msg: Value =
                serde_json::from_slice(&read_frame(&mut self.stream).unwrap()).unwrap();
            if msg["id"] != id {
                continue;
            }
            if let Some(err) = msg.get("error") {
                return Err(err["message"].as_str().unwrap_or("erro").to_owned());
            }
            return Ok(msg["result"].take());
        }
    }
}

#[test]
fn real_client_connect_as_ui_enforces_privilege_and_survives_shutdown_race() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("runtime");
    let config = dir.path().join("config");
    let data = dir.path().join("data");
    let repo = dir.path().join("repo");
    fs::create_dir_all(&runtime).unwrap();
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join("note.txt"), "inicial\n").unwrap();

    // Processo de teste dedicado (1 teste neste binário): define ambiente isolado.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var("XDG_CONFIG_HOME", &config);
        std::env::set_var("XDG_DATA_HOME", &data);
        std::env::set_var("HOME", dir.path());
    }

    let daemon_bin = Path::new(env!("CARGO_BIN_EXE_flux-daemon"));
    let sock = runtime.join("flux/daemon.sock");

    // 1) Primeiro launch usa `Client::connect_as_ui_with_binary` real -> `privileged == true`.
    let (mut ui1, priv1) =
        Client::connect_as_ui_with_binary(daemon_bin, Duration::from_secs(5)).unwrap();
    assert!(priv1, "primeiro launch deve autenticar via --ui-fd");

    ui1.call("project.add", json!({"path": repo})).unwrap();
    let ws_id = ui1.call("workspace.list", json!({})).unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let v1 = ui1
        .call(
            "workspace.file_read",
            json!({"workspace_id": ws_id, "path": "note.txt"}),
        )
        .unwrap()["version"]
        .as_str()
        .unwrap()
        .to_owned();

    // 2) Cliente no socket público (Unknown) e cliente contaminado como MCP são recusados.
    let mut pub_unknown = RawRpc::connect(&sock);
    let err_unknown = pub_unknown
        .call(
            "workspace.file_write",
            json!({
                "workspace_id": ws_id,
                "path": "note.txt",
                "content": "spoof-unknown\n",
                "expected_version": v1,
            }),
        )
        .unwrap_err();
    assert!(
        err_unknown.contains("interface autenticada"),
        "{err_unknown}"
    );

    let mut pub_mcp = RawRpc::connect(&sock);
    let _ = pub_mcp.call("acp.ask_question", json!({}));
    let err_mcp = pub_mcp
        .call(
            "workspace.file_write",
            json!({
                "workspace_id": ws_id,
                "path": "note.txt",
                "content": "spoof-mcp\n",
                "expected_version": v1,
            }),
        )
        .unwrap_err();
    assert!(err_mcp.contains("interface autenticada"), "{err_mcp}");
    assert_eq!(
        fs::read_to_string(repo.join("note.txt")).unwrap(),
        "inicial\n"
    );

    // 3) Canal --ui-fd consegue gravar normalmente.
    let saved1 = ui1
        .call(
            "workspace.file_write",
            json!({
                "workspace_id": ws_id,
                "path": "note.txt",
                "content": "salvo-ui-1\n",
                "expected_version": v1,
            }),
        )
        .unwrap();
    assert_eq!(saved1["status"], "saved");
    let v2 = saved1["version"].as_str().unwrap().to_owned();
    assert_eq!(
        fs::read_to_string(repo.join("note.txt")).unwrap(),
        "salvo-ui-1\n"
    );

    // 4) Fecha UI1: reabertura com daemon ocupado (terminal aberto) via `Client::connect_as_ui_with_binary` cai em `privileged == false`.
    ui1.call(
        "terminal.create",
        json!({"workspace_id": ws_id, "cols": 80, "rows": 24}),
    )
    .unwrap();
    drop(ui1);
    drop(pub_unknown);
    drop(pub_mcp);
    let (mut reopened, priv_reopen) =
        Client::connect_as_ui_with_binary(daemon_bin, Duration::from_secs(5)).unwrap();
    assert!(
        !priv_reopen,
        "reabertura com daemon ocupado não deve ganhar privilégio sem --ui-fd"
    );
    assert!(
        reopened
            .call(
                "workspace.file_write",
                json!({
                    "workspace_id": ws_id,
                    "path": "note.txt",
                    "content": "sem-privilegio\n",
                    "expected_version": v2,
                }),
            )
            .is_err()
    );

    // 5) Shutdown seguido IMEDIATAMENTE de `Client::connect_as_ui_with_binary` (sem `wait` externo!):
    // o cliente real precisa atravessar EOF/lock transitório e recuperar `privileged == true`.
    reopened.call("daemon.shutdown", json!({})).unwrap();
    drop(reopened);

    let (mut ui2, priv2) =
        Client::connect_as_ui_with_binary(daemon_bin, Duration::from_secs(8)).unwrap();
    assert!(
        priv2,
        "restart explícito via Client::connect_as_ui_with_binary deve recuperar --ui-fd"
    );

    let saved2 = ui2
        .call(
            "workspace.file_write",
            json!({
                "workspace_id": ws_id,
                "path": "note.txt",
                "content": "salvo-ui-2\n",
                "expected_version": v2,
            }),
        )
        .unwrap();
    assert_eq!(saved2["status"], "saved");
    assert_eq!(
        fs::read_to_string(repo.join("note.txt")).unwrap(),
        "salvo-ui-2\n"
    );

    ui2.call("daemon.shutdown", json!({})).unwrap();
    drop(ui2);

    // Aguarda shutdown real (socket removido e lock liberável) antes de destruir `TempDir`,
    // garantindo que o `wal_checkpoint` do daemon termine sem corrida.
    let lock_path = runtime.join("flux/flux-daemon.lock");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if !sock.exists()
            && let Ok(file) = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&lock_path)
            && file.try_lock().is_ok()
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "daemon2 não concluiu shutdown e checkpoint antes do prazo"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}
