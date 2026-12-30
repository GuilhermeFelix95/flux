//! Aprovação pendente: avisa pelo sistema sem app, sem dados da conversa, e é restaurada ao reabrir.

use std::{
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::Path,
    process::{Child, Command},
    thread,
    time::Duration,
};

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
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
    fn connect(socket: &Path) -> Self {
        let stream = (0..200)
            .find_map(|_| {
                thread::sleep(Duration::from_millis(25));
                UnixStream::connect(socket).ok()
            })
            .expect("daemon não abriu o socket");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        Self { stream, id: 0 }
    }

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
        }
    }
}

fn wait_for(path: &Path) -> String {
    (0..200)
        .find_map(|_| {
            thread::sleep(Duration::from_millis(50));
            std::fs::read_to_string(path)
                .ok()
                .filter(|t| t.ends_with('\n'))
        })
        .expect("notificação nativa não foi enviada")
}

#[test]
fn pending_approval_notifies_without_app_and_is_restored() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = Path::new(env!("CARGO_BIN_EXE_flux-daemon"));
    let mock = daemon.with_file_name("examples").join("mock_agent");
    assert!(mock.is_file(), "compile o exemplo mock_agent");
    let config = dir.path().join("c/flux");
    std::fs::create_dir_all(&config).unwrap();
    let toml = format!("[acp.providers.mock]\ncommand = [{:?}]\n", mock);
    std::fs::write(config.join("config.toml"), toml).unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    assert!(
        Command::new("git")
            .current_dir(&repo)
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );
    // `notify-send` falso: registra os argumentos em vez de tocar o desktop.
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let sent = dir.path().join("sent.txt");
    let fake = bin.join("notify-send");
    std::fs::write(&fake, format!("#!/bin/sh\necho \"$*\" >> {sent:?}\n")).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let _daemon = Daemon(
        Command::new(daemon)
            .env("HOME", dir.path())
            .env("XDG_CONFIG_HOME", dir.path().join("c"))
            .env("XDG_DATA_HOME", dir.path().join("d"))
            .env("XDG_STATE_HOME", dir.path().join("s"))
            .env("XDG_RUNTIME_DIR", dir.path().join("r"))
            .env("PATH", path)
            .env("FLUX_NOTIFY", "on")
            .spawn()
            .unwrap(),
    );
    let socket = dir.path().join("r/flux/daemon.sock");

    let mut cli = Client::connect(&socket);
    cli.call("project.add", json!({"path": repo}));
    let workspace = cli.call("workspace.list", json!({}))[0]["id"].clone();
    let thread_id = cli.call(
        "acp.thread_create",
        json!({"workspace_id": workspace, "provider_id": "mock"}),
    )["id"]
        .clone();
    cli.call(
        "acp.prompt",
        json!({"thread_id": thread_id, "text": "segredo-do-usuario: rode os testes"}),
    );

    let body = wait_for(&sent);
    eprintln!("notificação enviada: {body}");
    assert_eq!(
        body,
        "--app-name=Flux --hint=boolean:suppress-sound:true Flux Uma aprovação está aguardando você.\n"
    );

    let mut app = Client::connect(&socket);
    let items = app.call("attention.list", json!({}))["items"].clone();
    eprintln!("restaurado ao abrir: {items}");
    assert_eq!(items.as_array().unwrap().len(), 1, "{items}");
    assert_eq!(items[0]["kind"], "approval");
    assert_eq!(items[0]["thread_id"], thread_id);

    app.call("acp.cancel", json!({"thread_id": thread_id}));
    let cleared = loop {
        let message = app.read();
        if message["method"] == "attention.changed" {
            break message["params"]["items"].clone();
        }
    };
    assert_eq!(cleared, json!([]));
}

fn wait_items(client: &mut Client, what: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..80 {
        let items = client.call("attention.list", json!({}))["items"].clone();
        if what(&items) {
            return items;
        }
        thread::sleep(Duration::from_millis(100));
    }
    panic!("itens de atenção não mudaram");
}

#[test]
fn terminal_osc_notifications_are_private_derived_items_and_respect_focus() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = Path::new(env!("CARGO_BIN_EXE_flux-daemon"));
    // `notify-send` falso: registra os argumentos em vez de tocar o desktop.
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let sent = dir.path().join("sent.txt");
    let fake = bin.join("notify-send");
    std::fs::write(&fake, format!("#!/bin/sh\necho \"$*\" >> {sent:?}\n")).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let _daemon = Daemon(
        Command::new(daemon)
            .env("HOME", dir.path())
            .env("XDG_CONFIG_HOME", dir.path().join("c"))
            .env("XDG_DATA_HOME", dir.path().join("d"))
            .env("XDG_STATE_HOME", dir.path().join("s"))
            .env("XDG_RUNTIME_DIR", dir.path().join("r"))
            .env("PATH", path)
            .env("SHELL", "/bin/sh")
            .env("FLUX_NOTIFY", "on")
            .spawn()
            .unwrap(),
    );
    let socket = dir.path().join("r/flux/daemon.sock");
    let mut cli = Client::connect(&socket);

    // Cliente inscrito em segundo plano (`terminal.attach`) não pode esconder o alerta.
    let script = r"sleep 1; printf '\033]9;segredo-osc9\007'; sleep 30";
    let first = cli.call(
        "terminal.create",
        json!({"command": ["/bin/sh", "-c", script]}),
    )["id"]
        .clone();
    cli.call("terminal.attach", json!({"id": first, "grid": true}));
    let items = wait_items(&mut cli, |items| {
        items
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["thread_id"] == first))
    });
    eprintln!("atenção do terminal: {items}");
    assert!(!items.to_string().contains("segredo"), "{items}");
    let item = items
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["thread_id"] == first)
        .unwrap()
        .clone();
    let mut fields: Vec<&str> = item
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    fields.sort_unstable();
    assert_eq!(fields, ["key", "kind", "thread_id"]);
    assert_eq!(item["kind"], "question");

    let body = wait_for(&sent);
    eprintln!("notificação do terminal: {body}");
    assert_eq!(
        body,
        "--app-name=Flux --hint=boolean:suppress-sound:true Flux Uma pergunta aguarda sua resposta.\n"
    );
    assert!(!body.contains("segredo"));

    // Foco declarado pela UI (não `attach` de outro cliente): a notificação
    // não vira item e é considerada lida.
    let mut ui = Client::connect(&socket);
    ui.call("attention.list", json!({}));
    let script =
        r"sleep 1; printf '\033]777;notify;Titulo;segredo-osc777\007pronto777\n'; sleep 30";
    let second = cli.call(
        "terminal.create",
        json!({"command": ["/bin/sh", "-c", script]}),
    )["id"]
        .clone();
    ui.call(
        "ui.presence",
        json!({"focused": true, "floating": false, "focused_terminal": second}),
    );
    for _ in 0..80 {
        let snapshot = cli.call("terminal.snapshot", json!({"id": second}));
        if snapshot["lines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| line.as_str().unwrap().contains("pronto777"))
        {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    thread::sleep(Duration::from_millis(1100));
    let items = cli.call("attention.list", json!({}))["items"].clone();
    assert!(
        !items
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["thread_id"] == second),
        "{items}"
    );
    assert_eq!(std::fs::read_to_string(&sent).unwrap(), body.clone());

    // Mesmo ao sair do foco, o aviso visto não reaparece.
    ui.call(
        "ui.presence",
        json!({"focused": true, "floating": false, "focused_terminal": null}),
    );
    thread::sleep(Duration::from_millis(1200));
    let items = cli.call("attention.list", json!({}))["items"].clone();
    assert!(
        !items
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["thread_id"] == second),
        "{items}"
    );

    // Interagir com o terminal limpa o item pendente.
    cli.call(
        "terminal.input",
        json!({"id": first, "data": BASE64.encode("x")}),
    );
    let items = wait_items(&mut cli, |items| {
        !items
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["thread_id"] == first)
    });
    assert!(!items.to_string().contains("segredo"), "{items}");

    // O inbox é derivado: encerrar o terminal remove o item sem persistência.
    ui.call(
        "ui.presence",
        json!({"focused": false, "floating": false, "focused_terminal": null}),
    );
    let script = r"printf '\033]9;segredo-para-matar\007'; sleep 30";
    let third = cli.call(
        "terminal.create",
        json!({"command": ["/bin/sh", "-c", script]}),
    )["id"]
        .clone();
    wait_items(&mut cli, |items| {
        items
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["thread_id"] == third))
    });
    cli.call("terminal.kill", json!({"id": third}));
    wait_items(&mut cli, |items| {
        !items
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["thread_id"] == third)
    });
    assert!(!std::fs::read_to_string(&sent).unwrap().contains("segredo"));
}
