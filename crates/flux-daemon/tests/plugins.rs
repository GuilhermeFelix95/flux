//! Plugin Host LPP v1 pelo socket real: descoberta, bloco UI, ação, crash, reinício e
//! desativação persistida.

use std::{
    fs,
    os::unix::net::UnixStream,
    path::Path,
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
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
        send({"jsonrpc": "2.0", "id": req["id"], "result": {"ok": True}})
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
        send({"jsonrpc": "2.0", "id": req["id"], "result": {"ok": True}})
        send({"jsonrpc": "2.0", "method": "ui/update", "params": {
            "block_instance_id": bid,
            "root": {"type": "text", "value": f"count={count}"}
        }})
"#;

fn start_with_config(root: &Path, config: &str) -> (Daemon, Client) {
    let config_dir = root.join("c/flux");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(config_dir.join("config.toml"), config).unwrap();
    start(root)
}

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

fn plugin<'a>(list: &'a Value, id: &str) -> &'a Value {
    list.as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id)
        .unwrap_or_else(|| panic!("plugin {id} descoberto"))
}

fn state_is(list: &Value, id: &str, state: &str) -> bool {
    list.as_array()
        .is_some_and(|plugins| plugins.iter().any(|p| p["id"] == id && p["state"] == state))
}

fn slot_state_keeps_crashed(client: &mut Client, id: &str) {
    client.call(
        "plugin.slot_state",
        json!({
            "active": {"header": format!("{id}/s1")},
            "state": {"workspaces": [], "tabs": []}
        }),
    );
    let list = client.call("plugin.list", json!({}));
    assert!(
        state_is(&list, id, "crashed"),
        "slot_state não pode furar backoff ou limite: {list}"
    );
}

const HANG_PLUGIN: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def next_launch():
    try:
        with open("launches.txt") as f:
            return len(f.readlines()) + 1
    except FileNotFoundError:
        return 1

launch = 0
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    m, rid, p = req.get("method"), req.get("id"), req.get("params") or {}
    if m == "lpp/initialize":
        launch = next_launch()
        with open("launches.txt", "a") as f:
            f.write(str(launch) + "\n")
        if rid is not None:
            send({"jsonrpc": "2.0", "id": rid, "result": {"ok": True}})
    elif m == "block/open":
        if launch == 1:
            continue
        if rid is not None:
            send({"jsonrpc": "2.0", "id": rid, "result": {"ok": True}})
        send({"jsonrpc": "2.0", "method": "ui/update", "params": {
            "block_instance_id": p.get("block_instance_id"),
            "root": {"type": "text", "value": "launch=" + str(launch)}
        }})
    elif m == "block/action":
        if p.get("action_id") == "crash":
            sys.stderr.write("falha forcada\n")
            sys.stderr.flush()
            sys.exit(7)
        if rid is not None:
            send({"jsonrpc": "2.0", "id": rid, "result": {"ok": True}})
    elif rid is not None:
        send({"jsonrpc": "2.0", "id": rid, "result": {"ok": True}})
"#;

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
fn enforces_rpc_timeout_and_restart_backoff() {
    let dir = tempfile::tempdir().unwrap();
    let plugin_dir = dir.path().join("c/flux/plugins/hang-rs");
    fs::create_dir_all(&plugin_dir).unwrap();
    fs::write(
        plugin_dir.join("plugin.toml"),
        r#"
id = "hang-rs"
name = "Hang Rust"
command = ["python3", "-u", "main.py"]

[[contributes.blocks]]
id = "panel"
title = "Painel Hang"
kind = "ui"

[[contributes.slots]]
id = "s1"
slot = "header"
title = "Header Hang"
"#,
    )
    .unwrap();
    fs::write(plugin_dir.join("main.py"), HANG_PLUGIN).unwrap();

    let (_daemon, mut client) = start_with_config(dir.path(), "[plugins]\nrpc_timeout_ms = 200\n");
    client.call("plugin.enable", json!({"plugin_id": "hang-rs"}));
    let block = client.call(
        "plugin.block_open",
        json!({"plugin_id": "hang-rs", "block_id": "panel"}),
    )["id"]
        .clone();

    let list = wait(&mut client, "plugin.list", |v| {
        state_is(v, "hang-rs", "crashed")
    });
    let error = plugin(&list, "hang-rs")["error"]
        .as_str()
        .unwrap_or_default();
    assert!(error.contains("block/open"), "{list}");
    assert!(error.contains("200 ms"), "{list}");
    let first_crash = Instant::now();
    slot_state_keeps_crashed(&mut client, "hang-rs");

    wait(&mut client, "plugin.blocks", |v| {
        v.as_array()
            .is_some_and(|b| b.first().is_some_and(|b| b["root"]["value"] == "launch=2"))
    });
    let first_delay = first_crash.elapsed();
    assert!(
        first_delay >= Duration::from_millis(850),
        "backoff de 1s curto demais: {first_delay:?}"
    );
    assert!(
        first_delay < Duration::from_secs(3),
        "backoff de 1s longo demais: {first_delay:?}"
    );

    client.call(
        "plugin.block_action",
        json!({"block_instance_id": block, "action_id": "crash"}),
    );
    wait(&mut client, "plugin.list", |v| {
        state_is(v, "hang-rs", "crashed")
    });
    let second_crash = Instant::now();
    slot_state_keeps_crashed(&mut client, "hang-rs");

    wait(&mut client, "plugin.blocks", |v| {
        v.as_array()
            .is_some_and(|b| b.first().is_some_and(|b| b["root"]["value"] == "launch=3"))
    });
    let second_delay = second_crash.elapsed();
    assert!(
        second_delay >= Duration::from_millis(2_850),
        "backoff de 3s curto demais: {second_delay:?}"
    );
    assert!(
        second_delay < Duration::from_secs(5),
        "backoff de 3s longo demais: {second_delay:?}"
    );

    client.call(
        "plugin.block_action",
        json!({"block_instance_id": block, "action_id": "crash"}),
    );
    wait(&mut client, "plugin.list", |v| {
        state_is(v, "hang-rs", "crashed")
    });
    slot_state_keeps_crashed(&mut client, "hang-rs");

    client.call("plugin.disable", json!({"plugin_id": "hang-rs"}));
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

#[test]
fn runs_shortcuts_events_status_and_notifications() {
    let dir = tempfile::tempdir().unwrap();
    let plugin_dir = dir.path().join("c/flux/plugins/delivery3");
    fs::create_dir_all(&plugin_dir).unwrap();
    fs::write(
        plugin_dir.join("plugin.toml"),
        r#"
id = "delivery3"
name = "Delivery 3"
command = ["python3", "-u", "main.py"]

[contributes]
events = ["focus.changed"]

[[contributes.commands]]
id = "delivery3.run"
title = "Run D3"

[[contributes.keybindings]]
keys = "Ctrl + K"
command = "delivery3.run"

[[contributes.keybindings]]
keys = "Ctrl + Alt + P"
command = "delivery3.run"

[[contributes.status_items]]
id = "st1"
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
    if m == "command/execute":
        cmd = p.get("command_id")
        if cmd == "delivery3.status":
            send({
                "jsonrpc": "2.0",
                "method": "status/set",
                "params": {"item_id": "st1", "text": "PR #42 ok", "tone": "success", "tooltip": "checks verdes", "command_id": "delivery3.run"}
            })
        elif cmd == "delivery3.spam":
            for i in range(7):
                send({
                    "jsonrpc": "2.0",
                    "method": "notify/push",
                    "params": {"title": f"Aviso {i}", "level": "warn"}
                })
    elif m == "event/dispatch" and p.get("event") == "focus.changed":
        send({
            "jsonrpc": "2.0",
            "method": "status/set",
            "params": {"item_id": "st1", "text": "evento:" + str(p.get("payload", {}).get("tab_id")), "tone": "info"}
        })
"#,
    )
    .unwrap();

    let (daemon, mut client) = start(dir.path());
    client.call("plugin.enable", json!({"plugin_id": "delivery3"}));
    // Plugin com item na barra sobe ao ser ativado e de novo quando o Flux reabre.
    wait(&mut client, "plugin.list", |v| {
        state_is(v, "delivery3", "running")
    });
    drop(daemon);
    let (_daemon, mut client) = start(dir.path());
    wait(&mut client, "plugin.list", |v| {
        state_is(v, "delivery3", "running")
    });

    // 1. Conflito de atalho reservado (`ctrl+k`) e atalho válido (`ctrl+alt+p`).
    let list = client.call("plugin.list", json!({}));
    let plugin = list
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "delivery3")
        .unwrap();
    let conflicts = plugin["keybinding_conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 1, "{plugin}");
    assert_eq!(conflicts[0]["keys"], "ctrl+k");
    assert_eq!(conflicts[0]["reason"], "reservado pelo Flux");
    assert_eq!(plugin["keybindings"][1]["keys"], "ctrl+alt+p");

    // 2. status/set publica item e plugin.disable remove.
    client.call(
        "plugin.command_exec",
        json!({"plugin_id": "delivery3", "command_id": "delivery3.status"}),
    );
    let items = wait(&mut client, "plugin.status_items", |v| {
        v.as_array()
            .is_some_and(|a| a.len() == 1 && a[0]["text"] == "PR #42 ok")
    });
    assert_eq!(items[0]["tone"], "success");

    // 3. event/dispatch entrega evento assinado ao plugin em execução.
    client.call(
        "plugin.focus_changed",
        json!({"workspace_id": "ws1", "tab_id": "tab9"}),
    );
    wait(&mut client, "plugin.status_items", |v| {
        v.as_array()
            .is_some_and(|a| a.len() == 1 && a[0]["text"] == "evento:tab9")
    });

    // 4. notify/push emite notification e rate-limit descarta após 5 em 10s.
    client.events.clear();
    client.call(
        "plugin.command_exec",
        json!({"plugin_id": "delivery3", "command_id": "delivery3.spam"}),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        client.call("plugin.status_items", json!({}));
        let count = client
            .events
            .iter()
            .filter(|e| e["kind"] == "notification")
            .count();
        if count >= 5 {
            break;
        }
        thread::sleep(Duration::from_millis(30));
    }
    thread::sleep(Duration::from_millis(200));
    client.call("plugin.status_items", json!({}));
    let notif_count = client
        .events
        .iter()
        .filter(|e| e["kind"] == "notification")
        .count();
    assert_eq!(
        notif_count, 5,
        "rate-limit deve manter exatamente 5: {:?}",
        client.events
    );

    // Desativar remove status_items.
    client.call("plugin.disable", json!({"plugin_id": "delivery3"}));
    assert_eq!(client.call("plugin.status_items", json!({})), json!([]));
}

#[test]
fn deletes_user_plugin_and_refuses_non_removable_plugin() {
    let dir = tempfile::tempdir().unwrap();
    let user_plugin_dir = dir.path().join("c/flux/plugins/removable-one");
    fs::create_dir_all(&user_plugin_dir).unwrap();
    fs::write(
        user_plugin_dir.join("plugin.toml"),
        r#"
id = "removable-one"
name = "Removable One"
version = "0.1.0"
"#,
    )
    .unwrap();

    let (_daemon, mut client) = start(dir.path());
    let list = client.call("plugin.list", json!({}));
    let arr = list.as_array().unwrap();
    let user_plugin = arr
        .iter()
        .find(|p| p["id"] == "removable-one")
        .expect("removable-one descoberto");
    assert_eq!(user_plugin["removable"], true);

    // Apaga o plugin do usuário e confirma remoção do disco e da lista.
    let after = client.call("plugin.delete", json!({"plugin_id": "removable-one"}));
    assert!(
        after
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["id"] != "removable-one")
    );
    assert!(!user_plugin_dir.exists());

    // Se houver algum plugin oficial (removable == false), a remoção deve falhar.
    if let Some(official) = arr.iter().find(|p| p["removable"] == false) {
        let id = official["id"].as_str().unwrap();
        client.id += 1;
        let req = json!({
            "jsonrpc": "2.0",
            "id": client.id,
            "method": "plugin.delete",
            "params": {"plugin_id": id}
        });
        write_frame(&mut client.stream, req.to_string().as_bytes()).unwrap();
        loop {
            let msg = client.read();
            if msg["id"] == client.id {
                assert!(
                    msg.get("error").is_some(),
                    "plugin oficial não deve ser removível: {msg}"
                );
                break;
            }
        }
    }
}
