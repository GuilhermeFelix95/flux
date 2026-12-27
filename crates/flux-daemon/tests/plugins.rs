//! Plugin Host LPP v1 pelo socket real: descoberta, bloco UI, ação, crash, reinício e
//! desativação persistida.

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
    events: Vec<Value>,
}

impl Client {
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
}

const MANIFEST: &str = r#"
id = "mock-py"
name = "Mock Python"
version = "0.1.0"
description = "Teste LPP"
command = ["python3", "main.py"]

[[contributes.blocks]]
id = "panel"
title = "Painel Mock"
kind = "ui"
"#;

const PLUGIN: &str = r#"
import json, sys

def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()

count = 0
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    m = req.get("method")
    p = req.get("params") or {}
    if m == "lpp/initialize":
        send({"jsonrpc": "2.0", "id": req["id"], "result": {"ok": True}})
    elif m == "block/open":
        bid = p["block_instance_id"]
        send({"jsonrpc": "2.0", "method": "ui/update", "params": {
            "block_instance_id": bid,
            "root": {"type": "text", "value": f"count={count}"}
        }})
    elif m == "block/action":
        bid = p["block_instance_id"]
        if p.get("action_id") == "crash":
            sys.stderr.write("boom simulado\n")
            sys.stderr.flush()
            sys.exit(42)
        count += 1
        send({"jsonrpc": "2.0", "method": "ui/update", "params": {
            "block_instance_id": bid,
            "root": {"type": "text", "value": f"count={count}"}
        }})
"#;

fn start(root: &Path) -> (Daemon, Client) {
    let daemon = Daemon(
        Command::new(env!("CARGO_BIN_EXE_flux-daemon"))
            .env("HOME", root)
            .env("XDG_CONFIG_HOME", root.join("c"))
            .env("XDG_DATA_HOME", root.join("d"))
            .env("XDG_STATE_HOME", root.join("s"))
            .env("XDG_RUNTIME_DIR", root.join("r"))
            .spawn()
            .unwrap(),
    );
    let socket = root.join("r/flux/daemon.sock");
    let stream = (0..200)
        .find_map(|_| {
            thread::sleep(Duration::from_millis(25));
            UnixStream::connect(&socket).ok()
        })
        .expect("daemon não abriu o socket");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let client = Client {
        stream,
        id: 0,
        events: Vec::new(),
    };
    (daemon, client)
}

/// Consulta até a condição valer.
fn wait(client: &mut Client, method: &str, ok: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..200 {
        let value = client.call(method, json!({}));
        if ok(&value) {
            return value;
        }
        thread::sleep(Duration::from_millis(25));
    }
    panic!("tempo esgotado em {method}");
}

fn mock(list: &Value) -> &Value {
    list.as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "mock-py")
        .expect("mock-py descoberto")
}

#[test]
fn runs_ui_block_recovers_from_crash_and_remembers_disable() {
    let dir = tempfile::tempdir().unwrap();
    let plugin_dir = dir.path().join("c/flux/plugins/mock-py");
    fs::create_dir_all(&plugin_dir).unwrap();
    fs::write(plugin_dir.join("plugin.toml"), MANIFEST).unwrap();
    fs::write(plugin_dir.join("main.py"), PLUGIN).unwrap();

    let (daemon, mut client) = start(dir.path());
    let list = client.call("plugin.list", json!({}));
    // Por segurança, plugin recém-descoberto começa desativado até ativação explícita.
    assert_eq!(mock(&list)["state"], "disabled");

    client.call("plugin.enable", json!({"plugin_id": "mock-py"}));
    let list = client.call("plugin.list", json!({}));
    assert_eq!(mock(&list)["state"], "stopped");

    let block = client.call(
        "plugin.block_open",
        json!({"plugin_id": "mock-py", "block_id": "panel"}),
    )["id"]
        .clone();
    let shows = |text: &'static str| move |v: &Value| v[0]["root"]["value"] == text;
    wait(&mut client, "plugin.blocks", shows("count=0"));

    let action = |id: &str| json!({"block_instance_id": block, "action_id": id});
    client.call("plugin.block_action", action("inc"));
    wait(&mut client, "plugin.blocks", shows("count=1"));

    client.call("plugin.block_action", action("crash"));
    let list = wait(&mut client, "plugin.list", |v| {
        mock(v)["state"] == "crashed"
    });
    assert_eq!(mock(&list)["error"], "boom simulado");

    client.call("plugin.restart", json!({"plugin_id": "mock-py"}));
    wait(&mut client, "plugin.blocks", shows("count=0"));

    client.call("plugin.disable", json!({"plugin_id": "mock-py"}));
    assert_eq!(client.call("plugin.blocks", json!({})), json!([]));
    drop(daemon);

    let (_daemon, mut client) = start(dir.path());
    let list = client.call("plugin.list", json!({}));
    assert_eq!(mock(&list)["state"], "disabled");
}

#[test]
fn reads_theme_only_plugins_and_rejects_files_outside_them() {
    let dir = tempfile::tempdir().unwrap();
    let plugin_dir = dir.path().join("c/flux/plugins/cores");
    fs::create_dir_all(&plugin_dir).unwrap();
    fs::write(
        plugin_dir.join("plugin.toml"),
        r#"
id = "cores"
name = "Cores"

[[contributes.themes]]
id = "ok"
name = "Ok"
path = "ok.json"

[[contributes.themes]]
id = "fora"
name = "Fora"
path = "../fora.json"
"#,
    )
    .unwrap();
    fs::write(
        plugin_dir.join("ok.json"),
        r##"{"dark": false, "bg": "#010203", "background_image": "bg.png", "background_opacity": 0.3}"##,
    )
    .unwrap();
    fs::write(plugin_dir.join("bg.png"), b"\x89PNG\r\n\x1a\n").unwrap();
    fs::write(dir.path().join("c/flux/plugins/fora.json"), "{}").unwrap();

    let (_daemon, mut client) = start(dir.path());
    let list = client.call("plugin.list", json!({}));
    let plugin = list
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "cores")
        .expect("plugin sem command descoberto");
    let themes = plugin["themes"].as_array().unwrap();
    assert_eq!(themes.len(), 1);
    assert_eq!(themes[0]["colors"]["bg"], 0x010203);
    assert!(
        themes[0]["background_image"]
            .as_str()
            .unwrap()
            .ends_with("bg.png")
    );
    let op = themes[0]["background_opacity"].as_f64().unwrap();
    assert!((op - 0.3).abs() < 1e-5, "opacity={op}");
    assert!(
        plugin["error"].as_str().unwrap().contains("sai da pasta"),
        "{plugin}"
    );
}

#[test]
fn runs_slot_plugin_and_disables_with_kill_switch() {
    let dir = tempfile::tempdir().unwrap();
    let plugin_dir = dir.path().join("c/flux/plugins/my-slot");
    fs::create_dir_all(&plugin_dir).unwrap();
    fs::write(
        plugin_dir.join("plugin.toml"),
        r#"
id = "my-slot"
name = "My Slot"
command = ["python3", "-u", "main.py"]

[[contributes.slots]]
id = "custom-header"
slot = "header"
title = "Header Custom"
"#,
    )
    .unwrap();
    fs::write(
        plugin_dir.join("main.py"),
        r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    m, mid, p = msg.get("method"), msg.get("id"), msg.get("params") or {}
    if mid is not None:
        send({"jsonrpc": "2.0", "id": mid, "result": {"ok": True}})
    if m == "slot/render":
        send({
            "jsonrpc": "2.0",
            "method": "slot/update",
            "params": {
                "slot": p.get("slot"),
                "root": {"type": "text", "value": "header-ok"}
            }
        })
    elif m == "slot/action":
        send({
            "jsonrpc": "2.0",
            "method": "app/action",
            "params": {"action": "review.toggle", "payload": {}}
        })
"#,
    )
    .unwrap();

    let (_daemon, mut client) = start(dir.path());
    client.call("plugin.enable", json!({"plugin_id": "my-slot"}));

    let slots = client.call("plugin.slots", json!({}));
    assert_eq!(slots.as_array().unwrap().len(), 1);
    assert_eq!(slots[0]["plugin_id"], "my-slot");
    assert_eq!(slots[0]["spec"]["slot"], "header");

    client.call(
        "plugin.slot_state",
        json!({
            "active": {"header": "my-slot/custom-header"},
            "state": {"workspaces": [], "tabs": []}
        }),
    );
    client.call(
        "plugin.slot_action",
        json!({"plugin_id": "my-slot", "slot": "header", "action_id": "toggle"}),
    );

    let killed = client.call("plugin.disable_slots", json!({}));
    assert_eq!(killed["disabled"], json!(["my-slot"]));
    let slots_after = client.call("plugin.slots", json!({}));
    assert_eq!(slots_after, json!([]));
}
