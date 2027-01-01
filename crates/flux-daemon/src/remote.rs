//! Chat experimental autenticado por iroh, com uma lista própria de métodos.

use std::{
    sync::{Arc, Weak},
    time::Duration,
};

use flux_protocol::MAX_FRAME;
use iroh::{
    Endpoint, EndpointId,
    endpoint::{Connection, presets},
    protocol::{AcceptError, ProtocolHandler, Router},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Mutex,
    time::timeout,
};

use crate::server::Daemon;

const ALPN: &[u8] = b"flux-remote/0";
const CLIENT_ID_ENV: &str = "FLUX_EXPERIMENTAL_REMOTE_CLIENT_ID";
const MAX_REQUEST: usize = 64 * 1024;
const MAX_PROMPT_BYTES: usize = 8 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(15);

pub(crate) async fn start(daemon: Arc<Daemon>) -> Option<Router> {
    let client_id = std::env::var_os(CLIENT_ID_ENV)?;
    let Some(allowed) = client_id.to_str().and_then(|id| id.parse().ok()) else {
        eprintln!("{CLIENT_ID_ENV}: ID iroh inválido; acesso remoto desativado");
        return None;
    };
    match Endpoint::bind(presets::N0).await {
        Ok(endpoint) => {
            eprintln!("Flux remote (experimental): {}", endpoint.id());
            Some(router(endpoint, &daemon, allowed))
        }
        Err(error) => {
            eprintln!("Flux remote: {error}; acesso remoto desativado");
            None
        }
    }
}

fn router(endpoint: Endpoint, daemon: &Arc<Daemon>, allowed: EndpointId) -> Router {
    Router::builder(endpoint)
        .accept(
            ALPN,
            Remote {
                daemon: Arc::downgrade(daemon),
                allowed,
                session: Mutex::new(None),
            },
        )
        .spawn()
}

#[derive(Debug)]
struct Remote {
    daemon: Weak<Daemon>,
    allowed: EndpointId,
    // Uma conversa móvel atual por daemon. Sobrevive às conexões curtas de polling.
    session: Mutex<Option<Chat>>,
}

#[derive(Debug)]
struct Chat {
    thread: String,
    turn: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "method", content = "params", deny_unknown_fields)]
enum ChatRequest {
    #[serde(rename = "chat.create")]
    Create { project_id: String },
    #[serde(rename = "chat.prompt")]
    Prompt { thread_id: String, text: String },
    #[serde(rename = "chat.turn")]
    Turn { thread_id: String, turn_id: String },
}

impl ProtocolHandler for Remote {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        if connection.remote_id() != self.allowed {
            connection.close(1u32.into(), b"unauthorized");
            return Ok(());
        }
        let Ok(mut session) = self.session.try_lock() else {
            connection.close(2u32.into(), b"busy");
            return Ok(());
        };
        let Some(daemon) = self.daemon.upgrade() else {
            return Ok(());
        };
        let Ok(stream) = timeout(IO_TIMEOUT, connection.accept_bi()).await else {
            return Ok(());
        };
        let (mut send, mut recv) = stream?;
        let mut greeted = false;
        loop {
            let Ok(Ok(payload)) = timeout(IO_TIMEOUT, read_request(&mut recv)).await else {
                break;
            };
            let response = dispatch(&daemon, &payload, &mut greeted, &mut session).await;
            let payload = response.to_string();
            let write = async {
                send.write_u32(payload.len() as u32).await?;
                AsyncWriteExt::write_all(&mut send, payload.as_bytes()).await
            };
            if payload.len() > MAX_FRAME || !matches!(timeout(IO_TIMEOUT, write).await, Ok(Ok(())))
            {
                break;
            }
        }
        drop(session);
        if send.finish().is_ok() {
            let _ = timeout(IO_TIMEOUT, send.stopped()).await;
        }
        Ok(())
    }
}

async fn read_request(recv: &mut (impl AsyncReadExt + Unpin)) -> std::io::Result<Vec<u8>> {
    let len = recv.read_u32().await? as usize;
    if len > MAX_REQUEST {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut payload = vec![0; len];
    recv.read_exact(&mut payload).await?;
    Ok(payload)
}

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "error":{"code":code, "message":message}})
}

async fn dispatch(
    daemon: &Arc<Daemon>,
    payload: &[u8],
    greeted: &mut bool,
    chat: &mut Option<Chat>,
) -> Value {
    let Ok(request) = serde_json::from_slice::<Value>(payload) else {
        return error(&Value::Null, -32700, "Parse error");
    };
    let id = &request["id"];
    let Some(method) = request["method"]
        .as_str()
        .filter(|_| request["jsonrpc"] == "2.0" && (id.is_number() || id.is_string()))
    else {
        return error(&Value::Null, -32600, "Invalid request");
    };
    let result = match method {
        "daemon.hello" => {
            *greeted = false;
            let Ok(hello) = daemon.hello(&request["params"]) else {
                return error(
                    id,
                    -32000,
                    "Remote protocol version unavailable or incompatible",
                );
            };
            *greeted = true;
            hello
        }
        "project.list" if *greeted => {
            let daemon = Arc::clone(daemon);
            match tokio::task::spawn_blocking(move || {
                daemon.workspace_call("project.list", json!({}))
            })
            .await
            {
                Ok(Ok(projects)) => projects,
                _ => return error(id, -32603, "Internal error"),
            }
        }
        "chat.create" | "chat.prompt" | "chat.turn" if *greeted => {
            let Ok(request) = serde_json::from_value::<ChatRequest>(
                json!({"method": method, "params": &request["params"]}),
            ) else {
                return error(id, -32602, "Invalid chat parameters");
            };
            match chat_call(Arc::clone(daemon), chat, request).await {
                Ok(result) => result,
                Err((code, message)) => return error(id, code, message),
            }
        }
        "project.list" | "chat.create" | "chat.prompt" | "chat.turn" => {
            return error(id, -32000, "Call daemon.hello first");
        }
        _ => return error(id, -32601, "Method not found"),
    };
    json!({"jsonrpc":"2.0", "id":id, "result":result})
}

async fn chat_call(
    daemon: Arc<Daemon>,
    chat: &mut Option<Chat>,
    request: ChatRequest,
) -> Result<Value, (i32, &'static str)> {
    const INACTIVE_CHAT: (i32, &str) = (-32011, "Conversation is no longer active");
    match request {
        ChatRequest::Create { project_id } => {
            let result = tokio::task::spawn_blocking(move || {
                daemon.agents.create_remote_thread(&daemon, &project_id)
            })
            .await;
            let Ok(Ok(thread)) = result else {
                return Err((-32010, "Could not create a conversation for this project"));
            };
            let response = json!({"thread_id": thread});
            *chat = Some(Chat { thread, turn: None });
            Ok(response)
        }
        ChatRequest::Prompt { thread_id, text } => {
            let active = chat
                .as_mut()
                .filter(|chat| chat.thread == thread_id)
                .ok_or(INACTIVE_CHAT)?;
            if text.trim().is_empty() || text.len() > MAX_PROMPT_BYTES {
                return Err((-32602, "Prompt must contain 1 to 8192 bytes of text"));
            }
            let result = tokio::task::spawn_blocking(move || {
                daemon.agents.start_remote_turn(&daemon, &thread_id, text)
            })
            .await;
            let Ok(Ok(turn)) = result else {
                return Err((-32012, "Could not start a turn in this conversation"));
            };
            let response = json!({"turn_id": turn});
            active.turn = Some(turn);
            Ok(response)
        }
        ChatRequest::Turn { thread_id, turn_id } => {
            chat.as_ref()
                .filter(|chat| chat.thread == thread_id && chat.turn.as_deref() == Some(&turn_id))
                .ok_or(INACTIVE_CHAT)?;
            let result = tokio::task::spawn_blocking(move || {
                daemon.agents.remote_turn(&daemon, &thread_id, &turn_id)
            })
            .await;
            match result {
                Ok(Ok(turn)) => Ok(turn),
                _ => Err((-32013, "Could not read this turn")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Config, db, server::Paths};
    use flux_protocol::{PROTOCOL_VERSION, write_frame};
    use iroh::{
        EndpointAddr, RelayMode,
        endpoint::{ConnectionError, RecvStream, SendStream},
    };
    use std::net::Ipv4Addr;

    async fn local_endpoint() -> Endpoint {
        Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await
            .unwrap()
    }

    fn local_addr(endpoint: &Endpoint) -> EndpointAddr {
        let port = endpoint
            .bound_sockets()
            .into_iter()
            .find(|a| a.is_ipv4())
            .unwrap()
            .port();
        EndpointAddr::new(endpoint.id()).with_ip_addr((Ipv4Addr::LOCALHOST, port).into())
    }

    async fn rpc(
        send: &mut SendStream,
        recv: &mut RecvStream,
        method: &str,
        params: Value,
    ) -> Value {
        let request = json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params});
        let mut frame = Vec::new();
        write_frame(&mut frame, request.to_string().as_bytes()).unwrap();
        send.write_all(&frame).await.unwrap();
        let mut reply = vec![0; recv.read_u32().await.unwrap() as usize];
        recv.read_exact(&mut reply).await.unwrap();
        let reply: Value = serde_json::from_slice(&reply).unwrap();
        assert_eq!(reply["id"], 1);
        reply
    }

    #[tokio::test]
    async fn rejects_an_oversized_frame_from_its_header() {
        let (mut send, mut recv) = tokio::io::duplex(4);
        send.write_u32(MAX_REQUEST as u32 + 1).await.unwrap();
        let error = timeout(Duration::from_secs(1), read_request(&mut recv))
            .await
            .expect("the server must reject the header without waiting for a payload")
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn only_the_configured_key_can_use_the_allowlisted_rpc() {
        timeout(Duration::from_secs(15), async {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            let db = db::open(&dir.join("test.db")).unwrap();
            db.execute(
                "INSERT INTO projects VALUES ('p1', 'Demo', '/demo', 0, 0)",
                [],
            )
            .unwrap();
            let daemon = Daemon::new(
                Paths {
                    config: dir.join("config.toml"),
                    scrollback: dir.join("scrollback"),
                    runtime: dir.join("runtime"),
                    worktrees: dir.join("worktrees"),
                },
                Config::default(),
                db,
            );
            let client = local_endpoint().await;
            let server = local_endpoint().await;
            let addr = local_addr(&server);
            let router = super::router(server, &daemon, client.id());

            let unknown = local_endpoint().await;
            let connection = unknown.connect(addr.clone(), ALPN).await.unwrap();
            assert!(matches!(connection.closed().await,
                ConnectionError::ApplicationClosed(close) if close.error_code.into_inner() == 1));
            unknown.close().await;

            let connection = client.connect(addr, ALPN).await.unwrap();
            let (mut send, mut recv) = connection.open_bi().await.unwrap();
            let cases = [
                ("project.list", json!({}), json!(-32000)),
                ("chat.create", json!({"project_id":"p1"}), json!(-32000)),
                (
                    "daemon.hello",
                    json!({"protocol_version":"invalid"}),
                    json!(-32000),
                ),
                ("project.list", json!({}), json!(-32000)),
                (
                    "daemon.hello",
                    json!({"protocol_version":PROTOCOL_VERSION}),
                    Value::Null,
                ),
                ("daemon.claim_ui", json!({}), json!(-32601)),
                ("vault.list", json!({}), json!(-32601)),
                ("daemon.shutdown", json!({}), json!(-32601)),
                ("acp.thread_history", json!({}), json!(-32601)),
                ("acp.set_mode", json!({}), json!(-32601)),
                ("project.list", json!({}), Value::Null),
            ];
            for (method, params, expected_error) in cases {
                let reply = rpc(&mut send, &mut recv, method, params).await;
                assert_eq!(reply["error"]["code"], expected_error, "{method}: {reply}");
                if expected_error.is_null() {
                    match method {
                        "daemon.hello" => {
                            assert_eq!(reply["result"]["protocol_version"], PROTOCOL_VERSION)
                        }
                        "project.list" => assert_eq!(reply["result"][0]["name"], "Demo"),
                        _ => unreachable!(),
                    }
                }
            }
            connection.close(0u32.into(), b"done");
            client.close().await;
            router.shutdown().await.unwrap();
        })
        .await
        .expect("timed out talking to the remote daemon");
    }

    #[tokio::test]
    async fn remote_chat_reads_text_across_connections_and_leaves_approval_in_acp() {
        timeout(Duration::from_secs(20), check_remote_chat())
            .await
            .expect("remote chat did not complete");
    }

    async fn check_remote_chat() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mock = std::env::current_exe()
            .unwrap()
            .ancestors()
            .map(|path| path.join("examples/mock_agent"))
            .find(|path| path.is_file())
            .expect("build the host Rust example mock_agent first");
        let mut config = Config::default();
        config.acp.default_provider = "mock".into();
        config.acp.default_permission_mode = crate::config::PermissionMode::Autonomous;
        config.acp.providers.insert(
            "mock".into(),
            crate::config::Provider {
                command: vec![mock.to_str().unwrap().into()],
            },
        );
        let daemon = Daemon::new(
            Paths {
                config: dir.join("config.toml"),
                scrollback: dir.join("scrollback"),
                runtime: dir.join("runtime"),
                worktrees: dir.join("worktrees"),
            },
            config,
            db::open(&dir.join("test.db")).unwrap(),
        );
        let project_dir = dir.join("repo");
        std::fs::create_dir(&project_dir).unwrap();
        assert!(
            std::process::Command::new("git")
                .args(["init", "--quiet"])
                .current_dir(&project_dir)
                .status()
                .unwrap()
                .success()
        );
        daemon
            .workspace_call("project.add", json!({"path":project_dir}))
            .unwrap();

        let client = local_endpoint().await;
        let server = local_endpoint().await;
        let addr = local_addr(&server);
        let router = super::router(server, &daemon, client.id());
        let connect = async || {
            let connection = client.connect(addr.clone(), ALPN).await.unwrap();
            let (mut send, mut recv) = connection.open_bi().await.unwrap();
            let hello = rpc(
                &mut send,
                &mut recv,
                "daemon.hello",
                json!({"protocol_version":PROTOCOL_VERSION}),
            )
            .await;
            assert_eq!(hello["result"]["protocol_version"], PROTOCOL_VERSION);
            (connection, send, recv)
        };

        let (connection, mut send, mut recv) = connect().await;
        let projects = rpc(&mut send, &mut recv, "project.list", json!({})).await;
        let project = &projects["result"][0]["id"];
        let rejected = rpc(
            &mut send,
            &mut recv,
            "chat.create",
            json!({"project_id":project,"mode":"autonomous"}),
        )
        .await;
        assert_eq!(rejected["error"]["code"], -32602, "{rejected}");
        let created = rpc(
            &mut send,
            &mut recv,
            "chat.create",
            json!({"project_id":project}),
        )
        .await;
        let thread = created["result"]["thread_id"]
            .as_str()
            .expect("remote thread");
        let (mode, workspace): (String, String) = daemon
            .db()
            .query_row(
                "SELECT permission_mode, workspace_id FROM agent_threads WHERE id = ?1",
                [thread],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(mode, "ask");
        let desktop = daemon
            .agents
            .call(
                &daemon,
                "acp.thread_create",
                json!({"workspace_id":workspace}),
            )
            .unwrap();
        assert_eq!(desktop["mode"], "autonomous");
        let foreign = rpc(
            &mut send,
            &mut recv,
            "chat.prompt",
            json!({"thread_id":desktop["id"],"text":"Olá"}),
        )
        .await;
        assert_eq!(foreign["error"]["code"], -32011);
        let invalid = rpc(
            &mut send,
            &mut recv,
            "chat.prompt",
            json!({"thread_id":thread,"text":" ","include_memory":true}),
        )
        .await;
        assert_eq!(invalid["error"]["code"], -32602);
        let prompted = rpc(
            &mut send,
            &mut recv,
            "chat.prompt",
            json!({"thread_id":thread,"text":"Olá 🌎"}),
        )
        .await;
        let turn = prompted["result"]["turn_id"].as_str().expect("remote turn");
        send.finish().unwrap();
        assert_eq!(recv.read(&mut [0]).await.unwrap(), None);
        drop(connection);

        let (_connection, mut send, mut recv) = connect().await;
        let params = json!({"thread_id": thread, "turn_id": turn});
        loop {
            let snapshot = rpc(&mut send, &mut recv, "chat.turn", params.clone()).await;
            if snapshot["result"]["status"] == "waiting_desktop" {
                assert_eq!(
                    snapshot["result"],
                    json!({"status":"waiting_desktop", "text":"Vou rodar.", "truncated":false})
                );
                break;
            }
            assert_eq!(snapshot["result"]["status"], "running", "{snapshot}");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let history = daemon.agents.history(&daemon, thread).unwrap().0;
        assert_eq!(history["turns"][0]["prompt"], "Olá 🌎");
        let approval = json!({"thread_id":thread,"request_id":history["pending"][0]["request_id"],"decision":"approve_once"});
        let denied = rpc(
            &mut send,
            &mut recv,
            "acp.resolve_permission",
            approval.clone(),
        )
        .await;
        assert_eq!(denied["error"]["code"], -32601);
        let duplicate = rpc(
            &mut send,
            &mut recv,
            "chat.prompt",
            json!({"thread_id":thread,"text":"Outra mensagem"}),
        )
        .await;
        assert_eq!(duplicate["error"]["code"], -32012);
        // Resolve pela API ACP interna que o IPC do desktop usa.
        daemon
            .agents
            .call(&daemon, "acp.resolve_permission", approval)
            .unwrap();
        loop {
            let snapshot = rpc(&mut send, &mut recv, "chat.turn", params.clone()).await;
            if snapshot["result"]["status"] == "completed" {
                assert_eq!(snapshot["result"]["text"], "Vou rodar.sim");
                break;
            }
            assert_eq!(snapshot["result"]["status"], "running", "{snapshot}");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let next = rpc(
            &mut send,
            &mut recv,
            "chat.create",
            json!({"project_id":project}),
        )
        .await;
        assert_ne!(next["result"]["thread_id"], thread);
        let previous = rpc(&mut send, &mut recv, "chat.turn", params).await;
        assert_eq!(previous["error"]["code"], -32011);

        client.close().await;
        router.shutdown().await.unwrap();
    }
}
