#![cfg(unix)]
use flux_protocol::{read_frame, write_frame};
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

fn request(stream: &mut UnixStream, method: &str, params: Value) -> Value {
    let request = json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params});
    write_frame(stream, request.to_string().as_bytes()).unwrap();
    loop {
        let message: Value = serde_json::from_slice(&read_frame(stream).unwrap()).unwrap();
        if message["id"] == 1 {
            return message;
        }
    }
}

fn theme_plugin(dir: &Path, version: &str) {
    fs::create_dir_all(dir.join("themes")).unwrap();
    fs::write(
        dir.join("plugin.toml"),
        format!("id = \"temas-teste\"\nname = \"Temas\"\nversion = \"{version}\"\n"),
    )
    .unwrap();
}

#[test]
fn agent_folder_is_installed_disabled_and_updated_in_place() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let _daemon = Daemon(
        Command::new(env!("CARGO_BIN_EXE_flux-daemon"))
            .env("HOME", root)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("XDG_RUNTIME_DIR", root.join("runtime"))
            .spawn()
            .unwrap(),
    );
    let socket = root.join("runtime/flux/daemon.sock");
    let mut client = (0..200)
        .find_map(|_| {
            thread::sleep(Duration::from_millis(25));
            UnixStream::connect(&socket).ok()
        })
        .unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let source = root.join("work/temas");
    theme_plugin(&source, "1.0.0");
    let install =
        |client: &mut UnixStream| request(client, "plugin.install_local", json!({"path": source}));

    let installed = install(&mut client);
    assert_eq!(installed["result"]["enabled"], false, "{installed}");
    let list = request(&mut client, "plugin.list", json!({}));
    assert_eq!(list["result"][0]["id"], "temas-teste");
    assert_eq!(list["result"][0]["state"], "disabled");

    theme_plugin(&source, "2.0.0");
    assert_eq!(install(&mut client)["result"]["version"], "2.0.0");
    let destination = root.join("config/flux/plugins/temas-teste");
    assert!(
        fs::read_to_string(destination.join("plugin.toml"))
            .unwrap()
            .contains("2.0.0")
    );

    // Um link apontaria para fora da pasta: nada é trocado.
    std::os::unix::fs::symlink("/etc/hostname", source.join("fora")).unwrap();
    theme_plugin(&source, "3.0.0");
    assert!(install(&mut client).get("error").is_some());
    assert!(!destination.join("fora").exists());
    assert_eq!(
        request(&mut client, "plugin.list", json!({}))["result"][0]["version"],
        "2.0.0"
    );
}
