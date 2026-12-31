#![cfg(unix)]
use flux_protocol::{PluginMention, encode_plugin_mention, read_frame, write_frame};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::net::UnixStream,
    path::Path,
    process::{Child, Command},
    thread,
    time::Duration,
};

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
    fn call(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        write_frame(
            &mut self.stream,
            json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        loop {
            let response: Value =
                serde_json::from_slice(&read_frame(&mut self.stream).unwrap()).unwrap();
            if response["id"] == self.id {
                assert!(response.get("error").is_none(), "{method}: {response}");
                return response["result"].clone();
            }
        }
    }
}

/// Daemon isolado com o agente de teste e uma conversa já criada.
fn start() -> (tempfile::TempDir, Daemon, Client, Value) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let daemon = Path::new(env!("CARGO_BIN_EXE_flux-daemon"));
    let mock = daemon.with_file_name("examples").join("mock_agent");
    assert!(mock.is_file(), "compile o exemplo mock_agent");
    let config = root.join("config/flux");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.toml"),
        format!("[acp.providers.mock]\ncommand = [{mock:?}]\n"),
    )
    .unwrap();
    let repo = root.join("repo");
    fs::create_dir(&repo).unwrap();
    assert!(
        Command::new("git")
            .current_dir(&repo)
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );
    let capture = root.join("captured.json");
    let _daemon = Daemon(
        Command::new(daemon)
            .env("HOME", root)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("XDG_RUNTIME_DIR", root.join("runtime"))
            .env("FLUX_TEST_PROMPT_CAPTURE", &capture)
            .spawn()
            .unwrap(),
    );
    let socket = root.join("runtime/flux/daemon.sock");
    let stream = (0..200)
        .find_map(|_| {
            thread::sleep(Duration::from_millis(25));
            UnixStream::connect(&socket).ok()
        })
        .unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut client = Client { stream, id: 0 };
    client.call("project.add", json!({"path":repo}));
    let workspace = client.call("workspace.list", json!({}))[0]["id"].clone();
    let thread_id = client.call(
        "acp.thread_create",
        json!({"workspace_id":workspace,"provider_id":"mock"}),
    )["id"]
        .clone();
    (tmp, _daemon, client, thread_id)
}

fn wait_prompt(path: &Path, wanted: &str) -> String {
    (0..200)
        .find_map(|_| {
            thread::sleep(Duration::from_millis(25));
            fs::read_to_string(path).ok().filter(|c| c.contains(wanted))
        })
        .expect("agente não recebeu prompt")
}

#[test]
fn sends_readable_plugin_context_and_preserves_reference_in_history() {
    let (tmp, _daemon, mut client, thread_id) = start();
    let capture = tmp.path().join("captured.json");
    let token = encode_plugin_mention(&PluginMention {
        id: "temas".into(),
        name: "@flux-browser".into(),
        dir: "/tmp/meus temas".into(),
    });
    let prompt = format!("Edite {token}, por favor");
    client.call("acp.prompt", json!({"thread_id":thread_id, "text":prompt}));
    let captured = (0..200)
        .find_map(|_| {
            thread::sleep(Duration::from_millis(25));
            fs::read_to_string(&capture).ok()
        })
        .expect("agente não recebeu prompt");
    assert!(captured.contains("@flux-browser"), "{captured}");
    assert!(
        !captured.contains("flux_browser_context"),
        "um nome de plugin não deve ativar o Navegador: {captured}"
    );
    assert!(
        captured.contains("temas") && captured.contains("/tmp/meus temas"),
        "{captured}"
    );
    assert!(!captured.contains("$[flux-plugin:"), "{captured}");
    let history = client.call("acp.thread_history", json!({"thread_id":thread_id}));
    assert_eq!(history["turns"][0]["prompt"], prompt);
    let threads = client.call("acp.thread_list", json!({}));
    assert!(
        threads[0]["title"]
            .as_str()
            .unwrap()
            .contains("@flux-browser")
    );
    assert!(
        !threads[0]["title"]
            .as_str()
            .unwrap()
            .contains("flux-plugin")
    );
}

#[test]
fn sends_instructions_only_while_the_plugin_is_enabled() {
    let (tmp, _daemon, mut client, thread_id) = start();
    let capture = tmp.path().join("captured.json");
    let plugin = tmp.path().join("config/flux/plugins/regras");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(
        plugin.join("plugin.toml"),
        "id = \"regras\"\nname = \"Regras\"\n[[contributes.instructions]]\npath = \"regras.md\"\n",
    )
    .unwrap();
    fs::write(plugin.join("regras.md"), "Pergunte antes de codar.").unwrap();
    let list = client.call("plugin.reload", json!({}));
    assert!(list.to_string().contains("\"instructions\":true"), "{list}");

    // Plugin novo entra desligado: nada vai ao agente.
    client.call(
        "acp.prompt",
        json!({"thread_id":thread_id, "text":"primeiro"}),
    );
    let captured = wait_prompt(&capture, "primeiro");
    assert!(!captured.contains("Pergunte antes de codar"), "{captured}");

    client.call("plugin.enable", json!({"plugin_id":"regras"}));
    // Outra conversa: a primeira segue aberta, à espera da permissão do agente de teste.
    let workspace = client.call("workspace.list", json!({}))[0]["id"].clone();
    let other = client.call(
        "acp.thread_create",
        json!({"workspace_id":workspace,"provider_id":"mock"}),
    )["id"]
        .clone();
    client.call("acp.prompt", json!({"thread_id":other, "text":"segundo"}));
    let captured = wait_prompt(&capture, "segundo");
    assert!(captured.contains("Pergunte antes de codar"), "{captured}");
    let history = client.call("acp.thread_history", json!({"thread_id":other}));
    assert_eq!(history["turns"][0]["prompt"], "segundo");
}
