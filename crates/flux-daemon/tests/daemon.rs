use std::{
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::Path,
    process::{Child, Command},
    thread,
    time::Duration,
};

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use flux_protocol::{PROTOCOL_VERSION, read_frame, write_frame};
use serde_json::{Value, json};

struct Daemon {
    child: Child,
    dir: tempfile::TempDir,
}

impl Daemon {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_flux-daemon"))
            .env("HOME", dir.path())
            .env("XDG_CONFIG_HOME", dir.path().join("c"))
            .env("XDG_DATA_HOME", dir.path().join("d"))
            .env("XDG_STATE_HOME", dir.path().join("s"))
            .env("XDG_RUNTIME_DIR", dir.path().join("r"))
            .env("SHELL", "/bin/sh")
            .spawn()
            .unwrap();
        Self { child, dir }
    }

    fn socket(&self) -> std::path::PathBuf {
        self.dir.path().join("r/flux/daemon.sock")
    }

    fn connect(&self) -> Client {
        for _ in 0..200 {
            if let Ok(stream) = UnixStream::connect(self.socket()) {
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                return Client { stream, id: 0 };
            }
            thread::sleep(Duration::from_millis(25));
        }
        panic!("daemon não abriu o socket");
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Client {
    stream: UnixStream,
    id: u64,
}

impl Client {
    fn read(&mut self) -> Value {
        serde_json::from_slice(&read_frame(&mut self.stream).unwrap()).unwrap()
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.id += 1;
        let request = json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params});
        write_frame(&mut self.stream, request.to_string().as_bytes()).unwrap();
        loop {
            let message = self.read();
            if message["id"] != self.id {
                continue;
            }
            return match message.get("error") {
                Some(error) => Err(error["message"].as_str().unwrap().to_owned()),
                None => Ok(message["result"].clone()),
            };
        }
    }

    fn wait_for(&mut self, id: &str, what: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..200 {
            let snapshot = self.call("terminal.snapshot", json!({"id": id})).unwrap();
            if what(&snapshot) {
                return snapshot;
            }
            thread::sleep(Duration::from_millis(25));
        }
        panic!("condição não atingida");
    }
}

fn has_line(snapshot: &Value, text: &str) -> bool {
    snapshot["lines"]
        .as_array()
        .unwrap()
        .iter()
        .any(|line| line.as_str().unwrap().contains(text))
}

#[test]
fn terminal_survives_client_disconnect() {
    let daemon = Daemon::start();
    let mut client = daemon.connect();
    client
        .call(
            "daemon.hello",
            json!({"protocol_version": PROTOCOL_VERSION}),
        )
        .unwrap();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&daemon.socket()), 0o600);
    assert_eq!(mode(daemon.socket().parent().unwrap()), 0o700);

    let script = r"printf '\033]7501;state=blocked:kind=permission:msg=T2s/\033\\ola flux\n'; read x; echo recebido:$x; sleep 30";
    let created = client
        .call(
            "terminal.create",
            json!({"command": ["/bin/sh", "-c", script]}),
        )
        .unwrap();
    let id = created["id"].as_str().unwrap().to_owned();
    client.wait_for(&id, |s| has_line(s, "ola flux"));
    drop(client);

    let mut client = daemon.connect();
    let snapshot = client.call("terminal.attach", json!({"id": id})).unwrap();
    assert!(has_line(&snapshot, "ola flux"));
    assert_eq!(snapshot["state"], "waiting_approval");
    assert_eq!(snapshot["message"], "Ok?");

    let data = BASE64.encode("sim\n");
    client
        .call("terminal.input", json!({"id": id, "data": data}))
        .unwrap();
    client.wait_for(&id, |s| has_line(s, "recebido:sim"));

    client
        .call(
            "terminal.resize",
            json!({"id": id, "cols": 100, "rows": 30}),
        )
        .unwrap();
    assert_eq!(client.wait_for(&id, |_| true)["cols"], 100);
    assert!(
        client
            .call("terminal.resize", json!({"id": id, "cols": 0, "rows": 0}))
            .is_err()
    );

    let log = daemon
        .dir
        .path()
        .join(format!("s/flux/scrollback/{id}.log"));
    assert_eq!(mode(&log), 0o600);
    client.call("terminal.kill", json!({"id": id})).unwrap();
    assert!(!log.exists());
    assert_eq!(client.call("terminal.list", json!({})).unwrap(), json!([]));
}

#[test]
fn single_instance_and_clean_shutdown() {
    let mut daemon = Daemon::start();
    let mut client = daemon.connect();
    assert!(
        client
            .call("daemon.hello", json!({"protocol_version": "0"}))
            .is_err()
    );

    let second = Command::new(env!("CARGO_BIN_EXE_flux-daemon"))
        .env("HOME", daemon.dir.path())
        .env("XDG_DATA_HOME", daemon.dir.path().join("d"))
        .env("XDG_RUNTIME_DIR", daemon.dir.path().join("r"))
        .output()
        .unwrap();
    assert!(!second.status.success());

    client.call("terminal.create", json!({})).unwrap();
    client.call("daemon.shutdown", json!({})).unwrap();
    assert!(daemon.child.wait().unwrap().success());
    assert!(!daemon.socket().exists());
}

#[test]
fn grid_attach_streams_changed_cells_and_scrollback() {
    let daemon = Daemon::start();
    let mut client = daemon.connect();
    let script =
        r"seq 1 100; printf '\033[31mvermelho\033[0m 世a\n'; read x; echo depois; sleep 30";
    let created = client
        .call(
            "terminal.create",
            json!({"command": ["/bin/sh", "-c", script]}),
        )
        .unwrap();
    let id = created["id"].as_str().unwrap().to_owned();
    client.wait_for(&id, |s| has_line(s, "vermelho"));

    let attached = client
        .call("terminal.attach", json!({"id": id, "grid": true}))
        .unwrap();
    let frame = &attached["frame"];
    assert_eq!(frame["full"], true);
    let runs: Vec<&Value> = frame["lines"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|line| line[1].as_array().unwrap())
        .collect();
    let red = runs.iter().find(|r| r["text"] == "vermelho").unwrap();
    assert_eq!(red["fg"], 1);
    // Caractere largo fica sozinho e o seguinte começa duas colunas depois.
    let wide = runs.iter().position(|r| r["text"] == "世").unwrap();
    assert_eq!(
        runs[wide + 1]["col"].as_u64().unwrap(),
        runs[wide]["col"].as_u64().unwrap() + 2
    );

    let next_grid = |client: &mut Client, text: &str| {
        for _ in 0..50 {
            let message = client.read();
            if message["method"] == "terminal.grid" && message["params"].to_string().contains(text)
            {
                return message["params"].clone();
            }
        }
        panic!("quadro com {text} não chegou");
    };
    write_frame(
        &mut client.stream,
        json!({"jsonrpc": "2.0", "id": 99, "method": "terminal.scroll", "params": {"id": id, "lines": 1000}})
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    let top = next_grid(&mut client, "\"1\"");
    assert!(top["cursor"].is_null());

    let data = BASE64.encode("\n");
    write_frame(
        &mut client.stream,
        json!({"jsonrpc": "2.0", "id": 100, "method": "terminal.input", "params": {"id": id, "data": data}})
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    next_grid(&mut client, "depois");
}

#[test]
fn selects_and_copies_terminal_text() {
    let daemon = Daemon::start();
    let mut client = daemon.connect();
    client
        .call(
            "daemon.hello",
            json!({"protocol_version": PROTOCOL_VERSION}),
        )
        .unwrap();
    // 20 colunas: a segunda linha quebra pela largura e deve voltar inteira.
    let script = r"printf 'ver src/a.rs:42:9 ok\r\nabcdefghijklmnopqrstuvwxy\r\n'; sleep 30";
    let created = client
        .call(
            "terminal.create",
            json!({"command": ["/bin/sh", "-c", script], "cols": 20, "rows": 5}),
        )
        .unwrap();
    let id = created["id"].as_str().unwrap().to_owned();
    client.wait_for(&id, |s| has_line(s, "uvwxy"));
    let select = |client: &mut Client, col: u16, row: i32, right: bool, clicks: Option<u8>| {
        let params = json!({"id": id, "col": col, "row": row, "right": right, "clicks": clicks});
        client.call("terminal.select", params).unwrap();
        client
            .call("terminal.selection", json!({"id": id}))
            .unwrap()["text"]
            .clone()
    };

    assert_eq!(select(&mut client, 0, 0, false, Some(1)), Value::Null);
    assert_eq!(select(&mut client, 2, 0, true, None), "ver");
    assert_eq!(select(&mut client, 6, 0, false, Some(2)), "src/a.rs:42:9");
    assert_eq!(select(&mut client, 0, 1, false, Some(1)), Value::Null);
    assert_eq!(
        select(&mut client, 4, 2, true, None),
        "abcdefghijklmnopqrstuvwxy"
    );
    // Digitar limpa a seleção.
    client
        .call(
            "terminal.input",
            json!({"id": id, "data": BASE64.encode("x")}),
        )
        .unwrap();
    let copied = client
        .call("terminal.selection", json!({"id": id}))
        .unwrap();
    assert_eq!(copied["text"], Value::Null);
}
