use super::*;
use crate::{
    config::{Config, PermissionMode, Provider},
    db,
    mobile::{LISTEN_IP, settings},
    server::Paths,
};
use crypto_box::SecretKey;
use std::time::{Duration, Instant};
use tokio_tungstenite::{WebSocketStream, connect_async};

const REQUEST_VECTOR: &str = "AA0NDQ0NDQ0NDQ0NDQ0NDQ0NDQ0NDQ0NwP7-DpIUCD3MEWNc3Q61j2O-iJ6ljlTeP6uU_y20pj3wyqQF1pv52XC68zLCjafHlvkUF0V-IOya3oiejHLL7sLCEDIj7eM9uM9LO3OVzkve8h-yzNMECGu0THAWZyz4KxeWyUnTD-77mjs_XskC03PSVVD9Vee0XCtvJ8_KyoHBsesFqZMMt0FF7OFdOUqM";
const RESPONSE_VECTOR: &str = "AQ8PDw8PDw8PDw8PDw8PDw8PDw8PDw8PL1atPyfcFH9kK6t_zOvplReBpCLR40R5aVCPBzPMnStARpUvc0PoyQSgbyrzYROdL0QsJBtFjvhkd7OhVYhN50IljtG7ejnMhE-haAnzmk7tz2SRuLyCmjxZAjs29Hrrqtu-JsKHT6Y43L7g7A";

#[test]
fn tweetnacl_interoperability() {
    let device = SecretKey::from([7; 32]);
    let desktop = SecretKey::from([11; 32]);
    let cipher = SalsaBox::new(&device.public_key(), &desktop);
    let packet = decode(REQUEST_VECTOR).unwrap();
    let plaintext = cipher
        .decrypt(Nonce::from_slice(&packet[..24]), &packet[24..])
        .unwrap();
    let payload: Payload = serde_json::from_slice(&plaintext).unwrap();
    let challenge = encode([23; 32]);
    assert_eq!(payload.challenge, challenge);
    assert!(
        matches!(payload.request, chat::Request::Prompt { thread_id, text } if thread_id == "test" && text == "Olá 🌎")
    );

    let mut nonce = [15; 24];
    nonce[0] = 1;
    let plaintext = format!(r#"{{"challenge":"{challenge}","result":{{"text":"Recebido 🌎"}}}}"#);
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce), plaintext.as_bytes())
        .unwrap();
    assert_eq!(
        encode([nonce.as_slice(), &ciphertext].concat()),
        RESPONSE_VECTOR
    );
}

struct Phone {
    id: String,
    cipher: SalsaBox,
}

type Socket = WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

impl Phone {
    fn new(desktop: &PublicKey) -> Self {
        let key = SecretKey::from(random::<32>());
        Self {
            id: encode(key.public_key().as_bytes()),
            cipher: SalsaBox::new(desktop, &key),
        }
    }

    fn seal(&self, challenge: &str, request: Value) -> Value {
        let mut nonce = random::<24>();
        nonce[0] = 0;
        let plaintext =
            serde_json::to_vec(&json!({"challenge": challenge, "request": request})).unwrap();
        let encrypted = self
            .cipher
            .encrypt(Nonce::from_slice(&nonce), plaintext.as_slice())
            .unwrap();
        json!({"client": self.id, "sealed": encode([nonce.as_slice(), &encrypted].concat())})
    }

    async fn call(&self, url: &str, request: Value) -> Value {
        let (mut socket, challenge) = connect(url).await;
        socket
            .send(Message::text(self.seal(&challenge, request).to_string()))
            .await
            .unwrap();
        let reply = next_text(&mut socket).await;
        let packet = decode(&reply).unwrap();
        assert_eq!(packet[0], 1);
        let plain = self
            .cipher
            .decrypt(Nonce::from_slice(&packet[..24]), &packet[24..])
            .unwrap();
        let value: Value = serde_json::from_slice(&plain).unwrap();
        assert_eq!(value["challenge"], challenge);
        value
    }
}

async fn connect(url: &str) -> (Socket, String) {
    let (mut socket, _) = connect_async(url).await.unwrap();
    let challenge = next_text(&mut socket).await;
    (socket, challenge)
}

async fn next_text(socket: &mut Socket) -> String {
    socket
        .next()
        .await
        .unwrap()
        .unwrap()
        .into_text()
        .unwrap()
        .to_string()
}

async fn refused_frame(mut socket: Socket, envelope: Value) {
    socket
        .send(Message::text(envelope.to_string()))
        .await
        .unwrap();
    assert!(!matches!(socket.next().await, Some(Ok(Message::Text(_)))));
}

async fn manage(daemon: &Arc<Daemon>, method: &str, params: Value) -> Value {
    daemon.mobile.manage(daemon, method, params).await.unwrap()
}

#[tokio::test]
async fn loopback_pair_chat_approval_replay_and_revocation() {
    timeout(Duration::from_secs(25), exercise_bridge())
        .await
        .unwrap();
}

async fn exercise_bridge() {
    // No Git repo in this fixture. The checkpoint probe can only see an empty temp project.
    let root = tempfile::tempdir().unwrap();
    let project_root = root.path().join("project");
    std::fs::create_dir(&project_root).unwrap();
    let mock = std::env::current_exe()
        .unwrap()
        .ancestors()
        .map(|path| path.join("examples/mock_agent"))
        .find(|path| path.is_file())
        .expect("build the mock_agent example first");
    let test_daemon = || {
        let mut config = Config::default();
        config.acp.default_provider = "mock".into();
        config.acp.default_permission_mode = PermissionMode::Autonomous;
        config.acp.providers.insert(
            "mock".into(),
            Provider {
                command: vec![mock.to_str().unwrap().into()],
            },
        );
        Daemon::new(
            Paths {
                config: root.path().join("config.toml"),
                runtime: root.path().join("runtime"),
                scrollback: root.path().join("scrollback"),
                worktrees: root.path().join("worktrees"),
            },
            config,
            db::open(&root.path().join("test.db")).unwrap(),
        )
    };
    let daemon = test_daemon();
    {
        let db = daemon.db();
        db.execute(
            "INSERT INTO projects VALUES ('p1', 'Demo', ?1, 0, 0)",
            [project_root.to_str().unwrap()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO workspaces VALUES ('w1', 'p1', 'Principal', NULL, ?1, 0, 0, 0, 0)",
            [project_root.to_str().unwrap()],
        )
        .unwrap();
    }
    let status = manage(&daemon, "mobile.status", json!({})).await;
    assert_eq!(status["enabled"], false);
    assert_eq!(status["listening"], false);
    manage(&daemon, "mobile.enable", json!({})).await;
    let config = settings(&daemon).unwrap().unwrap();
    let url = format!("ws://{LISTEN_IP}:{}{PATH}", config.port);
    let phone = Phone::new(&config.key.public_key());
    let stranger = Phone::new(&config.key.public_key());
    let list = json!({"op":"project.list"});
    let invite = || manage(&daemon, "mobile.invite", json!({"address": LISTEN_IP}));

    assert_eq!(
        phone.call(&url, list.clone()).await["error"],
        "unauthorized"
    );
    let status = invite().await;
    let qr = status["pairing"]["qr"].as_str().unwrap();
    let parts: Vec<_> = qr.split(':').collect();
    assert_eq!(
        parts[..4],
        ["flux-wifi", "1", "127.0.0.1", &config.port.to_string()]
    );
    assert_eq!(parts[4], encode(config.key.public_key().as_bytes()));
    assert!(!qr.contains(&encode(config.key.to_bytes())));
    let pair = json!({"op":"pair","ticket":parts[5]});
    {
        let mut state = daemon.mobile.0.lock().await;
        if let Some(Pairing::Invite { deadline, .. }) = &mut state.pairing {
            *deadline = Instant::now();
        }
    }
    assert_eq!(phone.call(&url, pair).await["error"], "invite_unavailable");
    let status = invite().await;
    let qr = status["pairing"]["qr"].as_str().unwrap();
    let pair = json!({"op":"pair","ticket":qr.rsplit(':').next().unwrap()});
    assert_eq!(
        stranger
            .call(&url, json!({"op":"pair","ticket":"wrong"}))
            .await["error"],
        "invite_unavailable"
    );
    let code = phone.call(&url, pair.clone()).await["result"]["code"].clone();
    assert!(code.as_str().is_some_and(|code| code.len() == 6));
    assert_eq!(
        stranger.call(&url, pair).await["error"],
        "invite_unavailable"
    );
    assert_eq!(
        phone.call(&url, list.clone()).await["error"],
        "unauthorized"
    );
    assert_eq!(
        phone.call(&url, json!({"op":"device.status"})).await["result"]["status"],
        "pending"
    );
    assert!(
        daemon
            .mobile
            .manage(&daemon, "mobile.confirm", json!({"id":"stale"}))
            .await
            .is_err()
    );
    let status = manage(&daemon, "mobile.status", json!({})).await;
    assert_eq!(status["pairing"]["code"], code);
    manage(
        &daemon,
        "mobile.confirm",
        json!({"id":status["pairing"]["id"]}),
    )
    .await;
    assert_eq!(
        phone.call(&url, list.clone()).await["result"],
        json!([{"id":"p1","name":"Demo"}])
    );
    assert_eq!(
        stranger.call(&url, list.clone()).await["error"],
        "unauthorized"
    );
    for action in ["mobile.reject", "mobile.confirm"] {
        let status = invite().await;
        let qr = status["pairing"]["qr"].as_str().unwrap();
        let requested = stranger
            .call(
                &url,
                json!({"op":"pair","ticket":qr.rsplit(':').next().unwrap()}),
            )
            .await;
        assert!(requested["result"]["code"].is_string());
        let status = manage(&daemon, "mobile.status", json!({})).await;
        manage(&daemon, action, json!({"id":status["pairing"]["id"]})).await;
        let reply = stranger.call(&url, json!({"op":"device.status"})).await;
        assert_eq!(
            reply["result"]["status"],
            if action == "mobile.confirm" {
                "authorized"
            } else {
                "unauthorized"
            }
        );
    }

    let create = json!({"op":"chat.create","project_id":"p1"});
    let (mut socket, challenge) = connect(&url).await;
    let frame = phone.seal(&challenge, create.clone());
    socket.send(Message::text(frame.to_string())).await.unwrap();
    next_text(&mut socket).await;
    // A fully authenticated request from a previous socket cannot be used again.
    let (socket, _) = connect(&url).await;
    refused_frame(socket, frame).await;
    let (socket, challenge) = connect(&url).await;
    let mut damaged = phone.seal(&challenge, create);
    let mut packet = decode(damaged["sealed"].as_str().unwrap()).unwrap();
    packet[35] ^= 1;
    damaged["sealed"] = json!(encode(packet));
    refused_frame(socket, damaged).await;
    let threads = phone
        .call(&url, json!({"op":"chat.list","project_id":"p1"}))
        .await;
    let threads = threads["result"].as_array().unwrap();
    assert_eq!(threads.len(), 1);
    let thread = &threads[0]["thread_id"];
    assert_eq!(
        stranger
            .call(&url, json!({"op":"chat.list","project_id":"p1"}))
            .await["result"],
        json!([])
    );
    assert_eq!(
        stranger
            .call(
                &url,
                json!({"op":"chat.prompt","thread_id":thread,"text":"hello"})
            )
            .await["error"],
        "inactive_chat"
    );
    manage(&daemon, "mobile.revoke", json!({"id":stranger.id})).await;
    let mode: (String, String) = daemon
        .db()
        .query_row(
            "SELECT permission_mode, provider_id FROM agent_threads WHERE id = ?1",
            [thread.as_str().unwrap()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(mode, ("ask".into(), "mock".into()));
    assert_eq!(
        phone
            .call(
                &url,
                json!({"op":"chat.prompt","thread_id":"other","text":"hello"})
            )
            .await["error"],
        "inactive_chat"
    );
    let (socket, challenge) = connect(&url).await;
    refused_frame(
        socket,
        phone.seal(
            &challenge,
            json!({"op":"chat.prompt","thread_id":thread,"text":"hello","mode":"autonomous"}),
        ),
    )
    .await;
    let prompted = phone
        .call(
            &url,
            json!({"op":"chat.prompt","thread_id":thread,"text":"Olá 🌎"}),
        )
        .await;
    let query =
        json!({"op":"chat.turn","thread_id":thread,"turn_id":prompted["result"]["turn_id"]});
    assert!(query["turn_id"].is_string(), "{prompted}");
    loop {
        let snapshot = phone.call(&url, query.clone()).await;
        if snapshot["result"]["status"] == "waiting_desktop" {
            assert_eq!(snapshot["result"]["text"], "Vou rodar.");
            break;
        }
        assert_eq!(snapshot["result"]["status"], "running", "{snapshot}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let history = daemon
        .agents
        .history(&daemon, thread.as_str().unwrap())
        .unwrap()
        .0;
    assert_eq!(history["turns"][0]["prompt"], "Olá 🌎");
    let approval = json!({"thread_id":thread,"request_id":history["pending"][0]["request_id"],"decision":"approve_once"});
    for op in [
        "acp.resolve_permission",
        "acp.thread_history",
        "daemon.shutdown",
        "vault.list",
    ] {
        let (socket, challenge) = connect(&url).await;
        refused_frame(socket, phone.seal(&challenge, json!({"op":op}))).await;
    }
    assert_eq!(
        phone.call(&url, query.clone()).await["result"]["status"],
        "waiting_desktop"
    );
    daemon
        .agents
        .call(&daemon, "acp.resolve_permission", approval)
        .unwrap();
    loop {
        let snapshot = phone.call(&url, query.clone()).await;
        if snapshot["result"]["status"] == "completed" {
            assert_eq!(snapshot["result"]["text"], "Vou rodar.sim");
            break;
        }
        assert_eq!(snapshot["result"]["status"], "running", "{snapshot}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    daemon.mobile.shutdown().await;
    assert!(TcpStream::connect((LISTEN_IP, config.port)).await.is_err());
    drop(daemon);
    let daemon = test_daemon();
    daemon.mobile.restore(&daemon).await;
    assert_eq!(
        phone.call(&url, list.clone()).await["result"][0]["id"],
        "p1"
    );
    let status = manage(&daemon, "mobile.disable", json!({})).await;
    assert_eq!(status["devices"].as_array().unwrap().len(), 1);
    assert!(TcpStream::connect((LISTEN_IP, config.port)).await.is_err());
    daemon.mobile.restore(&daemon).await;
    assert!(TcpStream::connect((LISTEN_IP, config.port)).await.is_err());
    manage(&daemon, "mobile.enable", json!({})).await;
    assert_eq!(
        phone.call(&url, list.clone()).await["result"][0]["id"],
        "p1"
    );
    manage(&daemon, "mobile.revoke", json!({"id":phone.id})).await;
    assert_eq!(phone.call(&url, list).await["error"], "unauthorized");
    daemon.mobile.shutdown().await;
}
