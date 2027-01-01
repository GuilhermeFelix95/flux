mod features;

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
        matches!(payload.request, chat::Request::Prompt { thread_id, text, .. } if thread_id == "test" && text == "Olá 🌎")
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

    async fn state_until(
        &self,
        url: &str,
        thread: &Value,
        ready: impl Fn(&Value) -> bool,
    ) -> Value {
        loop {
            let reply = self
                .call(url, json!({"op":"chat.state","thread_id":thread}))
                .await;
            assert!(reply.get("error").is_none(), "{reply}");
            if ready(&reply["result"]) {
                return reply["result"].clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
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
        config.acp.providers.insert(
            "mock-steer".into(),
            Provider {
                command: vec![
                    mock.to_str().unwrap().into(),
                    "--steer".into(),
                    "--ignore-config=fast".into(),
                ],
            },
        );
        config.acp.providers.insert(
            "mock-failing".into(),
            Provider {
                command: vec![mock.to_str().unwrap().into(), "--fail-session".into()],
            },
        );
        config.acp.providers.insert(
            "mock-missing".into(),
            Provider {
                command: vec![root.path().join("missing").display().to_string()],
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
    let set_mode =
        |mode: &str| json!({"op":"chat.permission.mode.set","thread_id":thread,"mode":mode});
    assert_eq!(
        stranger.call(&url, set_mode("autonomous")).await["error"],
        "inactive_chat"
    );
    let (socket, challenge) = connect(&url).await;
    refused_frame(socket, phone.seal(&challenge, set_mode("invalid"))).await;
    for mode in ["autonomous", "auto_edit", "ask"] {
        assert_eq!(
            phone.call(&url, set_mode(mode)).await["result"],
            json!({"mode": mode})
        );
        assert_eq!(
            phone
                .call(&url, json!({"op":"chat.state","thread_id":thread}))
                .await["result"]["mode"],
            mode
        );
    }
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
    let permission = |thread: &Value, id: &Value, decision: &str| json!({"op":"chat.permission.decide","thread_id":thread,"permission_id":id,"decision":decision});
    let pending = |state: &Value| state["permissions"][0]["id"].is_string();
    let state = phone.state_until(&url, thread, pending).await;
    let id = &state["permissions"][0]["id"];
    assert_eq!(state["turns"][0]["status"], "waiting_approval");
    assert_eq!(state["turns"][0]["provider_id"], "mock");
    assert_eq!(
        state["permissions"][0],
        json!({"id": id, "kind": "execute"})
    );
    for request in [
        json!({"op":"chat.state","thread_id":thread}),
        permission(thread, id, "allow_all"),
        json!({"op":"chat.permission.ask","thread_id":thread}),
    ] {
        assert_eq!(stranger.call(&url, request).await["error"], "inactive_chat");
    }
    let second = phone
        .call(&url, json!({"op":"chat.create","project_id":"p1"}))
        .await;
    let other = &second["result"]["thread_id"];
    assert!(other.is_string());
    assert_eq!(
        phone.call(&url, permission(other, id, "allow_all")).await["error"],
        "permission_failed"
    );
    for request in [
        permission(thread, id, "approve_session"),
        json!({"op":"chat.permission.ask","thread_id":thread,"mode":"autonomous"}),
    ] {
        let (socket, challenge) = connect(&url).await;
        refused_frame(socket, phone.seal(&challenge, request)).await;
    }

    assert_eq!(
        phone.call(&url, set_mode("auto_edit")).await["result"]["mode"],
        "auto_edit"
    );
    let state = phone.state_until(&url, thread, pending).await;
    assert_eq!(state["permissions"][0]["id"], *id);
    assert_eq!(
        phone
            .call(&url, json!({"op":"chat.state","thread_id":other}))
            .await["result"]["mode"],
        "ask"
    );
    assert_eq!(
        phone.call(&url, set_mode("ask")).await["result"]["mode"],
        "ask"
    );

    for text in ["segunda", "terceira"] {
        let queued = phone
            .call(
                &url,
                json!({"op":"chat.prompt","thread_id":thread,"text":text}),
            )
            .await;
        assert!(queued["result"]["turn_id"].is_null(), "{queued}");
    }
    let state = phone
        .state_until(&url, thread, |s| s["queue"].as_array().unwrap().len() == 2)
        .await;
    assert_eq!(state["queue"][0]["status"], "awaiting_approval");
    assert_eq!(state["queue"][1]["text"], "terceira");

    let desktop = {
        let daemon = daemon.clone();
        tokio::task::spawn_blocking(move || {
            daemon
                .agents
                .call(&daemon, "acp.resolve_permission", approval)
        })
    };
    let (desktop, mobile) = tokio::join!(desktop, phone.call(&url, permission(thread, id, "deny")));
    let desktop_won = desktop.unwrap().is_ok();
    assert_ne!(desktop_won, mobile.get("result").is_some());
    assert_eq!(
        phone.call(&url, permission(thread, id, "allow_all")).await["error"],
        "permission_failed"
    );

    let state = phone
        .state_until(&url, thread, |s| {
            pending(s) && s["turns"][1]["status"] == "waiting_approval"
        })
        .await;
    assert_eq!(state["mode"], "ask");
    assert_eq!(
        state["turns"][0]["text"],
        if desktop_won {
            "Vou rodar.sim"
        } else {
            "Vou rodar.nao"
        }
    );
    assert_eq!(state["turns"][1]["prompt"], "segunda");
    let id = &state["permissions"][0]["id"];
    assert_eq!(
        phone.call(&url, permission(thread, id, "deny")).await["result"],
        json!({})
    );
    let state = phone
        .state_until(&url, thread, |s| {
            pending(s) && s["turns"][2]["status"] == "waiting_approval"
        })
        .await;
    assert_eq!(state["turns"][1]["text"], "Vou rodar.nao");
    assert_eq!(state["turns"][2]["prompt"], "terceira");
    let id = &state["permissions"][0]["id"];
    assert_eq!(
        phone
            .call(&url, permission(thread, id, "approve_once"))
            .await["result"],
        json!({})
    );
    let state = phone
        .state_until(&url, thread, |s| s["turns"][2]["status"] == "completed")
        .await;
    assert_eq!(state["mode"], "ask");

    let prompt =
        |thread: &Value, text: &str| json!({"op":"chat.prompt","thread_id":thread,"text":text});
    phone.call(&url, prompt(thread, "quatro")).await;
    let state = phone.state_until(&url, thread, pending).await;
    let id = &state["permissions"][0]["id"];
    assert_eq!(
        phone.call(&url, permission(thread, id, "allow_all")).await["result"],
        json!({})
    );
    let history = daemon
        .agents
        .history(&daemon, thread.as_str().unwrap())
        .unwrap()
        .0;
    assert_eq!(history["thread"]["mode"], "autonomous");
    phone.call(&url, prompt(thread, "cinco")).await;
    let state = phone
        .state_until(&url, thread, |s| s["turns"][4]["status"] == "completed")
        .await;
    assert_eq!(state["mode"], "autonomous");
    assert_eq!(state["turns"][4]["text"], "Vou rodar.sim");

    let create_desktop = || {
        daemon
            .agents
            .call(&daemon, "acp.thread_create", json!({"workspace_id":"w1"}))
            .unwrap()["id"]
            .clone()
    };
    let desktop_thread = create_desktop();
    let global_thread = create_desktop();
    daemon
        .agents
        .register_global_assistant(&daemon, global_thread.as_str().unwrap())
        .unwrap();
    let listed = stranger
        .call(&url, json!({"op":"chat.list","project_id":"p1","offset":0}))
        .await;
    assert_eq!(listed["result"].as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(listed["result"][0]["thread_id"], desktop_thread);
    assert_eq!(
        phone
            .call(&url, json!({"op":"chat.state","thread_id":global_thread}))
            .await["error"],
        "inactive_chat"
    );
    daemon
        .agents
        .call(
            &daemon,
            "acp.prompt",
            json!({"thread_id":desktop_thread,"text":"iniciada no desktop"}),
        )
        .unwrap();
    let shared = phone
        .state_until(&url, &desktop_thread, |s| {
            s["turns"][0]["status"] == "completed"
        })
        .await;
    assert_eq!(shared["turns"][0]["prompt"], "iniciada no desktop");
    {
        let db = daemon.db();
        for (kind, payload) in [
            (
                "tool_call",
                json!({"toolCallId":"opaque","kind":"read","status":"pending",
                "title":"private-title","locations":[{"path":"/private/example"}],
                "rawInput":{"command":"private-command"}}),
            ),
            (
                "tool_call_update",
                json!({"toolCallId":"opaque","status":"completed",
                "rawOutput":"private-output","content":["private-diff"]}),
            ),
        ] {
            db.execute(
                "INSERT INTO agent_events (thread_id, turn_id, kind, payload, created_at)
                VALUES (?1, ?2, ?3, ?4, 0)",
                rusqlite::params![
                    desktop_thread.as_str().unwrap(),
                    shared["turns"][0]["id"].as_str().unwrap(),
                    kind,
                    payload.to_string()
                ],
            )
            .unwrap();
        }
    }
    let shared = phone
        .call(&url, json!({"op":"chat.state","thread_id":desktop_thread}))
        .await;
    assert_eq!(
        shared["result"]["turns"][0]["tools"],
        json!([{"kind":"read","status":"completed"}])
    );
    assert!(!shared.to_string().contains("private-"));
    let providers = phone
        .call(
            &url,
            json!({"op":"chat.providers","thread_id":desktop_thread}),
        )
        .await;
    assert!(
        providers["result"]
            .as_array()
            .unwrap()
            .contains(&json!({"id":"mock-steer","label":"mock-steer"}))
    );
    assert!(
        !providers["result"]
            .as_array()
            .unwrap()
            .iter()
            .any(|provider| provider["id"] == "mock-missing")
    );
    let set_provider =
        |id| json!({"op":"chat.provider.set","thread_id":desktop_thread,"provider_id":id});
    let load_options = json!({"op":"chat.options.load","thread_id":desktop_thread});
    assert_eq!(
        phone.call(&url, set_provider("mock-failing")).await["result"],
        json!({})
    );
    for attempt in 0..2 {
        if attempt == 1 {
            assert_eq!(
                phone.call(&url, load_options.clone()).await["result"],
                json!({})
            );
        }
        let failed = phone
            .state_until(&url, &desktop_thread, |state| {
                state["options_status"] != "loading"
            })
            .await;
        assert_eq!(
            failed["options_status"], "failed",
            "startup failure is otherwise indistinguishable from options never loaded"
        );
        assert_eq!(failed["config_options"], json!([]));
    }
    assert_eq!(
        phone.call(&url, set_provider("mock-steer")).await["result"],
        json!({})
    );
    let options = phone
        .state_until(&url, &desktop_thread, |s| s["options_status"] == "ready")
        .await;
    assert_eq!(options["provider_id"], "mock-steer");
    assert_eq!(options["turns"][0]["provider_id"], "mock");
    let set_config = |config, value| {
        json!({
            "op":"chat.config.set","thread_id":desktop_thread,"provider_id":"mock-steer",
            "config_id":config,"value":value
        })
    };
    assert_eq!(
        phone.call(&url, set_config("model", "inexistente")).await["error"],
        "config_failed"
    );
    let mut stale_choice = set_config("model", "smart");
    stale_choice["provider_id"] = json!("mock");
    assert_eq!(
        phone.call(&url, stale_choice).await["error"],
        "config_failed"
    );
    for (index, config, value) in [(0, "model", "smart"), (1, "effort", "high")] {
        assert_eq!(
            phone.call(&url, set_config(config, value)).await["result"],
            json!({})
        );
        phone
            .state_until(&url, &desktop_thread, |s| {
                s["config_update"] == "idle" && s["config_options"][index]["current"] == value
            })
            .await;
    }
    assert_eq!(
        phone.call(&url, set_config("model", "fast")).await["result"],
        json!({})
    );
    let declined = phone
        .state_until(&url, &desktop_thread, |s| s["config_update"] == "failed")
        .await;
    assert_eq!(declined["config_options"][0]["current"], "smart");
    assert_eq!(
        phone
            .call(&url, json!({"op":"chat.state","thread_id":thread}))
            .await["result"]["provider_id"],
        "mock"
    );
    {
        let db = daemon.db();
        let defaults: u32 = db
            .query_row(
                "SELECT count(*) FROM plugin_kv WHERE plugin_id = 'flux:prefs'
            AND (key = 'default_provider' OR key LIKE 'provider_config:%')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(defaults, 0);
    }

    daemon
        .agents
        .call(
            &daemon,
            "acp.set_provider",
            json!({
                "thread_id": other, "provider_id": "mock-steer",
            }),
        )
        .unwrap();
    let independent = phone
        .state_until(&url, other, |s| s["options_status"] == "ready")
        .await;
    assert_eq!(independent["provider_id"], "mock-steer");
    assert_eq!(independent["config_options"][0]["current"], "fast");
    assert_eq!(independent["config_options"][1]["current"], "medium");
    phone.call(&url, prompt(other, "inicial")).await;
    let working = phone
        .state_until(&url, other, |s| s["turns"][0]["text"] == "trabalhando. ")
        .await;
    assert_eq!(working["can_configure"], false);
    let mut busy_choice = set_config("model", "smart");
    busy_choice["thread_id"] = other.clone();
    assert_eq!(
        phone.call(&url, busy_choice).await["error"],
        "config_failed"
    );
    phone.call(&url, prompt(other, "ajuste")).await;
    let state = phone
        .state_until(&url, other, |s| s["turns"][0]["forwarded"][0] == "ajuste")
        .await;
    assert_eq!(state["turns"].as_array().unwrap().len(), 1);
    assert_eq!(state["queue"], json!([]));
    assert_eq!(
        phone.call(&url, set_mode("auto_edit")).await["result"]["mode"],
        "auto_edit"
    );
    manage(&daemon, "mobile.revoke", json!({"id":stranger.id})).await;

    daemon.mobile.shutdown().await;
    assert!(TcpStream::connect((LISTEN_IP, config.port)).await.is_err());
    drop(daemon);
    let daemon = test_daemon();
    daemon.mobile.restore(&daemon).await;
    assert_eq!(
        phone
            .call(
                &url,
                json!({"op":"chat.options.load","thread_id":desktop_thread})
            )
            .await["result"],
        json!({})
    );
    let options = phone
        .state_until(&url, &desktop_thread, |s| s["options_status"] == "ready")
        .await;
    assert_eq!(options["config_options"][0]["current"], "smart");
    assert_eq!(options["config_options"][1]["current"], "high");
    assert_eq!(
        phone.call(&url, list.clone()).await["result"][0]["id"],
        "p1"
    );
    let chat_state = json!({"op":"chat.state","thread_id":thread});
    assert_eq!(
        phone.call(&url, chat_state.clone()).await["result"]["mode"],
        "auto_edit"
    );
    let ask = json!({"op":"chat.permission.ask","thread_id":thread});
    assert_eq!(phone.call(&url, ask).await["result"], json!({}));
    phone.call(&url, prompt(thread, "seis")).await;
    let state = phone.state_until(&url, thread, pending).await;
    assert_eq!(state["mode"], "ask");
    assert_eq!(state["turns"][5]["prompt"], "seis");
    assert_eq!(
        phone
            .call(
                &url,
                permission(thread, &state["permissions"][0]["id"], "deny")
            )
            .await["result"],
        json!({})
    );
    phone
        .state_until(&url, thread, |s| s["turns"][5]["status"] == "completed")
        .await;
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
    assert_eq!(
        phone.call(&url, chat_state.clone()).await["error"],
        "unauthorized"
    );
    let invite = manage(&daemon, "mobile.invite", json!({"address": LISTEN_IP})).await;
    let qr = invite["pairing"]["qr"].as_str().unwrap();
    let paired = stranger
        .call(
            &url,
            json!({"op":"pair","ticket":qr.rsplit(':').next().unwrap()}),
        )
        .await;
    assert!(paired["result"]["code"].is_string());
    let status = manage(&daemon, "mobile.status", json!({})).await;
    manage(
        &daemon,
        "mobile.confirm",
        json!({"id":status["pairing"]["id"]}),
    )
    .await;
    assert_eq!(
        stranger.call(&url, chat_state).await["error"],
        "inactive_chat"
    );
    assert_eq!(
        stranger
            .call(&url, json!({"op":"chat.list","project_id":"p1"}))
            .await["result"][0]["thread_id"],
        desktop_thread
    );
    daemon.mobile.shutdown().await;
}
