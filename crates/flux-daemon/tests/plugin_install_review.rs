#![cfg(unix)]
use flux_protocol::{read_frame, write_frame};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::net::UnixStream,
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

#[test]
fn install_refuses_invalid_values_and_returns_warnings() {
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
    let source = root.join("work/p");
    fs::create_dir_all(&source).unwrap();
    let manifest = |place: &str| {
        fs::write(
            source.join("plugin.toml"),
            format!(
                "id = \"p\"\nname = \"P\"\nautor = \"x\"\ncommand = [\"true\"]\n\
                 [[contributes.blocks]]\nid = \"b\"\ntitle = \"B\"\nplace = \"{place}\"\n\
                 [[contributes.themes]]\nid = \"t\"\nname = \"Cinza\"\npath = \"t.json\"\n"
            ),
        )
        .unwrap();
    };
    fs::write(
        source.join("t.json"),
        r##"{"fg":"#777777","bg":"#888888"}"##,
    )
    .unwrap();

    manifest("direita");
    let refused = request(&mut client, "plugin.install_local", json!({"path": source}));
    assert!(
        refused["error"].to_string().contains("direita"),
        "{refused}"
    );

    manifest("right");
    let installed = request(&mut client, "plugin.install_local", json!({"path": source}));
    let warnings = installed["result"]["warnings"].to_string();
    assert!(
        warnings.contains("autor") && warnings.contains("Cinza"),
        "{installed}"
    );
    let list = request(&mut client, "plugin.list", json!({}));
    assert_eq!(list["result"][0]["warnings"].as_array().unwrap().len(), 2);
}
