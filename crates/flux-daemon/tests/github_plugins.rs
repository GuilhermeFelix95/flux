#![cfg(unix)]
use flux_protocol::{read_frame, write_frame};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::{fs::PermissionsExt, io::AsRawFd, net::UnixStream},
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
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let request = json!({"jsonrpc":"2.0", "id":self.id, "method":method, "params":params});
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
        let message = self.request(method, params);
        assert!(message.get("error").is_none(), "{method}: {message}");
        message["result"].clone()
    }
}
fn git(repo: &Path, args: &[&str]) {
    assert!(
        Command::new("/usr/bin/git")
            .current_dir(repo)
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}
fn commit(repo: &Path, version: &str) {
    fs::write(
        repo.join("plugin.toml"),
        format!("id = \"test-github\"\nname = \"Teste\"\nversion = \"{version}\"\n"),
    )
    .unwrap();
    git(repo, &["add", "plugin.toml"]);
    git(
        repo,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-q",
            "-m",
            version,
        ],
    );
}
#[test]
fn installs_disabled_checks_versions_and_protects_local_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let repo = root.join("source");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    commit(&repo, "1.0.0");
    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    let wrapper = bin.join("git");
    fs::write(&wrapper, r##"#!/usr/bin/python3
import os,sys,time
args = ["protocol.file.allow=always" if a == "protocol.file.allow=never" else a for a in sys.argv[1:]]
args = ["file://" + os.environ["FLUX_TEST_REPO"] if a == "https://github.com/example/plugin.git" else a for a in args]
if "clone" in args: time.sleep(0.5)
os.execv("/usr/bin/git", ["git"] + args)
"##).unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    let (ui, child_socket) = UnixStream::pair().unwrap();
    ui.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let fd = child_socket.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    assert!(flags >= 0);
    assert_eq!(
        unsafe { libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) },
        0
    );
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let _daemon = Daemon(
        Command::new(env!("CARGO_BIN_EXE_flux-daemon"))
            .args(["--ui-fd", &fd.to_string()])
            .env("HOME", root)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("XDG_RUNTIME_DIR", root.join("runtime"))
            .env("PATH", path)
            .env("FLUX_TEST_REPO", &repo)
            .spawn()
            .unwrap(),
    );
    drop(child_socket);
    let socket = root.join("runtime/flux/daemon.sock");
    let ordinary = (0..200)
        .find_map(|_| {
            thread::sleep(Duration::from_millis(25));
            UnixStream::connect(&socket).ok()
        })
        .unwrap();
    ordinary
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut ordinary = Client {
        stream: ordinary,
        id: 0,
    };
    let mut client = Client { stream: ui, id: 0 };
    let url = "https://github.com/example/plugin";
    assert!(
        ordinary
            .request("plugin.github_install", json!({"url":url}))
            .get("error")
            .is_some()
    );
    let install_id = client.id + 1;
    let list_id = client.id + 2;
    client.id = list_id;
    write_frame(&mut client.stream, json!({"jsonrpc":"2.0","id":install_id,"method":"plugin.github_install","params":{"url":url}}).to_string().as_bytes()).unwrap();
    write_frame(
        &mut client.stream,
        json!({"jsonrpc":"2.0","id":list_id,"method":"plugin.list","params":{}})
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    let mut installed = None;
    let mut list_first = false;
    while installed.is_none() || !list_first {
        let response: Value =
            serde_json::from_slice(&read_frame(&mut client.stream).unwrap()).unwrap();
        if response["id"] == list_id {
            assert!(
                installed.is_none(),
                "listagem ficou bloqueada pela instalação"
            );
            list_first = true;
        }
        if response["id"] == install_id {
            installed = Some(response["result"].clone());
            if !list_first {
                break;
            }
        }
    }
    assert!(list_first, "a listagem deve responder durante o download");
    let installed = installed.unwrap();
    assert_eq!(installed["id"], "test-github");
    assert_eq!(
        client.call("plugin.list", json!({}))[0]["state"],
        "disabled"
    );
    assert!(
        client
            .request("plugin.github_install", json!({"url":url}))
            .get("error")
            .is_some()
    );
    assert_eq!(
        client.call("plugin.github_check", json!({}))[0]["available"],
        false
    );
    commit(&repo, "2.0.0");
    let check = client.call("plugin.github_check", json!({}));
    assert_eq!(check[0]["available"], true);
    assert_eq!(check[0]["remote_version"], "2.0.0");
    let installed_dir = root.join("config/flux/plugins/test-github");
    fs::write(installed_dir.join("local.txt"), "minha edição").unwrap();
    assert!(
        client
            .request("plugin.github_update", json!({"plugin_id":"test-github"}))
            .get("error")
            .is_some()
    );
    assert_eq!(
        fs::read_to_string(installed_dir.join("local.txt")).unwrap(),
        "minha edição"
    );
    fs::remove_file(installed_dir.join("local.txt")).unwrap();
    client.call("plugin.github_update", json!({"plugin_id":"test-github"}));
    let list = client.call("plugin.list", json!({}));
    assert_eq!(list[0]["version"], "2.0.0");
    assert_eq!(list[0]["state"], "disabled");
    fs::write(repo.join("plugin.toml"), "id = \"test-github\"\nname = \"Teste\"\nversion = \"3.0.0\"\n[[contributes.blocks]]\nid = \"painel\"\ntitle = \"Painel\"\nkind = \"ui\"\n").unwrap();
    git(&repo, &["add", "plugin.toml"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-q",
            "-m",
            "manifesto inválido",
        ],
    );
    let invalid = client.call("plugin.github_check", json!({}));
    eprintln!("verificação de manifesto inválido: {invalid}");
    assert!(
        invalid[0]["error"].is_string(),
        "manifesto sem comando deve ser recusado"
    );
    assert!(
        client
            .request("plugin.github_update", json!({"plugin_id":"test-github"}))
            .get("error")
            .is_some()
    );
    assert_eq!(client.call("plugin.list", json!({}))[0]["version"], "2.0.0");
    let plugins = root.join("config/flux/plugins");
    let other = plugins.join("other");
    fs::create_dir_all(other.join("shared")).unwrap();
    fs::write(
        other.join("plugin.toml"),
        "id = \"other\"\nname = \"Other\"\n",
    )
    .unwrap();
    fs::write(
        other.join("shared/plugin.toml"),
        "id = \"linked\"\nname = \"Linked\"\n",
    )
    .unwrap();
    fs::write(other.join("shared/important.txt"), "preservar").unwrap();
    std::os::unix::fs::symlink(other.join("shared"), plugins.join("linked")).unwrap();
    client.call("plugin.reload", json!({}));
    let deletion = client.request("plugin.delete", json!({"plugin_id":"linked"}));
    eprintln!("remoção por link simbólico: {deletion}");
    assert!(deletion.get("error").is_some());
    assert_eq!(
        fs::read_to_string(other.join("shared/important.txt")).unwrap(),
        "preservar"
    );
}
