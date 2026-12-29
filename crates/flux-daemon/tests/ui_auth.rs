//! Teste IPC real validando `--ui-fd` vs socket público e reconexão após reinício.

use std::{
    fs,
    os::unix::{
        io::AsRawFd,
        net::UnixStream,
        process::CommandExt,
    },
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use flux_protocol::{PROTOCOL_VERSION, read_frame, write_frame};
use serde_json::{Value, json};

struct Rpc {
    stream: UnixStream,
    next_id: u64,
}

impl Rpc {
    fn new(stream: UnixStream) -> Self {
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        Self { stream, next_id: 0 }
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        write_frame(&mut self.stream, req.to_string().as_bytes()).unwrap();
        loop {
            let mut msg: Value = serde_json::from_slice(&read_frame(&mut self.stream).unwrap()).unwrap();
            if msg["id"] != id {
                continue;
            }
            if let Some(err) = msg.get("error") {
                return Err(err["message"].as_str().unwrap_or("erro").to_owned());
            }
            return Ok(msg["result"].take());
        }
    }

    fn try_call(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        self.stream.set_read_timeout(Some(timeout)).map_err(|e| e.to_string())?;
        self.stream.set_write_timeout(Some(timeout)).map_err(|e| e.to_string())?;
        self.next_id += 1;
        let id = self.next_id;
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        write_frame(&mut self.stream, req.to_string().as_bytes()).map_err(|e| e.to_string())?;
        loop {
            let bytes = read_frame(&mut self.stream).map_err(|e| e.to_string())?;
            let mut msg: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            if msg["id"] != id {
                continue;
            }
            if let Some(err) = msg.get("error") {
                return Err(err["message"].as_str().unwrap_or("erro").to_owned());
            }
            return Ok(msg["result"].take());
        }
    }

    fn try_hello(&mut self, timeout: Duration) -> Result<(), String> {
        self.try_call("daemon.hello", json!({"protocol_version": PROTOCOL_VERSION}), timeout)
            .map(|_| ())
    }

    fn hello(&mut self) {
        self.call("daemon.hello", json!({"protocol_version": PROTOCOL_VERSION}))
            .unwrap();
    }
}

fn spawn_daemon_with_ui_fd_no_hello(root: &Path) -> (Child, Rpc) {
    let runtime = root.join("runtime");
    let config = root.join("config");
    let data = root.join("data");
    fs::create_dir_all(&runtime).unwrap();
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(&data).unwrap();

    let (ui_end, daemon_end) = UnixStream::pair().unwrap();
    let fd = daemon_end.as_raw_fd();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flux-daemon"));
    cmd.args(["--ui-fd", &fd.to_string()])
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("XDG_CONFIG_HOME", &config)
        .env("XDG_DATA_HOME", &data)
        .env("HOME", root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    unsafe {
        cmd.pre_exec(move || {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = cmd.spawn().unwrap();
    drop(daemon_end);
    (child, Rpc::new(ui_end))
}

fn spawn_daemon_with_ui_fd(root: &Path) -> (Child, Rpc) {
    let (child, mut ui) = spawn_daemon_with_ui_fd_no_hello(root);
    ui.hello();
    (child, ui)
}

fn wait_for_socket(sock: &Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if sock.exists() && UnixStream::connect(sock).is_ok() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("socket do daemon não ficou disponível em 5s: {}", sock.display());
}

#[test]
fn real_ipc_enforces_ui_fd_and_recovers_privilege_on_explicit_restart() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join("note.txt"), "inicial\n").unwrap();

    let sock = dir.path().join("runtime/flux/daemon.sock");
    let (mut daemon1, mut ui1) = spawn_daemon_with_ui_fd(dir.path());
    wait_for_socket(&sock);

    // Prepara projeto e lê versão inicial.
    ui1.call("project.add", json!({"path": repo})).unwrap();
    let ws_id = ui1.call("workspace.list", json!({})).unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let v1 = ui1
        .call("workspace.file_read", json!({"workspace_id": ws_id, "path": "note.txt"}))
        .unwrap()["version"]
        .as_str()
        .unwrap()
        .to_owned();

    // Cliente no socket público (Unknown) NÃO pode salvar arquivo.
    let mut pub_unknown = Rpc::new(UnixStream::connect(&sock).unwrap());
    pub_unknown.hello();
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
    assert!(err_unknown.contains("interface autenticada"), "{err_unknown}");

    // Cliente contaminado como MCP também NÃO pode salvar arquivo.
    let mut pub_mcp = Rpc::new(UnixStream::connect(&sock).unwrap());
    pub_mcp.hello();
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
    assert_eq!(fs::read_to_string(repo.join("note.txt")).unwrap(), "inicial\n");

    // Canal privado --ui-fd consegue salvar normalmente.
    let saved = ui1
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
    assert_eq!(saved["status"], "saved");
    let v2 = saved["version"].as_str().unwrap().to_owned();
    assert_eq!(fs::read_to_string(repo.join("note.txt")).unwrap(), "salvo-ui-1\n");

    // Fecha a UI: daemon continua vivo e socket público segue SEM privilégio de escrita.
    drop(ui1);
    let mut reopened_unpriv = Rpc::new(UnixStream::connect(&sock).unwrap());
    reopened_unpriv.hello();
    assert!(
        reopened_unpriv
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

    // Reinício explícito SEM chamar `daemon1.wait()` antes: retry lida com o lock durante shutdown.
    reopened_unpriv.call("daemon.shutdown", json!({})).unwrap();
    drop(reopened_unpriv);
    let deadline = Instant::now() + Duration::from_secs(5);
    let (mut daemon2, mut ui2) = loop {
        let (child, mut candidate) = spawn_daemon_with_ui_fd_no_hello(dir.path());
        if candidate.try_hello(Duration::from_millis(500)).is_ok() {
            break (child, candidate);
        }
        let mut child = child;
        let _ = child.wait();
        if Instant::now() >= deadline {
            panic!("daemon2 não conseguiu assumir lock após shutdown do daemon1");
        }
        thread::sleep(Duration::from_millis(30));
    };
    let _ = daemon1.wait();
    wait_for_socket(&sock);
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
    assert_eq!(fs::read_to_string(repo.join("note.txt")).unwrap(), "salvo-ui-2\n");

    ui2.call("daemon.shutdown", json!({})).unwrap();
    let _ = daemon2.wait();
}
