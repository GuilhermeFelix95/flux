//! Agente ACP de mentira para os testes: pede permissão para rodar um comando.
//!
//! Com argumentos vira roteirizado, sem permissões: `--script` responde "ok"; `--usage=N/M`
//! informa uso alto em prompts comuns; `--compact` anuncia `/compact`; `--quota` falha com
//! `-32003`; `--log=ARQ` anota cada prompt com a sessão e o modelo; `--delay=MS` atrasa cada turno.
//! `--image` envia também um pixel PNG como ContentBlock::Image para testar recebimento.
//! `--tool-image` envia esse pixel no conteúdo padrão de uma ferramenta ACP.

use std::{
    io::Write,
    sync::{Arc, Mutex},
};

use agent_client_protocol::{
    Agent, Error, Stdio, UntypedMessage,
    v1::schema::{
        AgentCapabilities, AvailableCommand, AvailableCommandsUpdate, ContentBlock, ContentChunk,
        InitializeRequest, InitializeResponse, LoadSessionRequest, LoadSessionResponse,
        NewSessionRequest, NewSessionResponse, PermissionOption, PermissionOptionKind,
        PromptRequest, PromptResponse, RequestPermissionOutcome, RequestPermissionRequest,
        SessionConfigOption, SessionConfigOptionCategory, SessionConfigSelectOption,
        SessionNotification, SessionUpdate, SetSessionConfigOptionRequest,
        SetSessionConfigOptionResponse, StopReason, TextContent, ToolCallUpdate,
        ToolCallUpdateFields, ToolKind, UsageUpdate,
    },
};

fn config_options(model: &str, effort: &str) -> Vec<SessionConfigOption> {
    vec![
        SessionConfigOption::select(
            "model",
            "Model",
            model.to_owned(),
            vec![
                SessionConfigSelectOption::new("fast", "Fast"),
                SessionConfigSelectOption::new("smart", "Smart"),
            ],
        )
        .category(SessionConfigOptionCategory::Model),
        SessionConfigOption::select(
            "effort",
            "Effort",
            effort.to_owned(),
            vec![
                SessionConfigSelectOption::new("low", "Low"),
                SessionConfigSelectOption::new("medium", "Medium"),
                SessionConfigSelectOption::new("high", "High"),
            ],
        )
        .category(SessionConfigOptionCategory::ThoughtLevel),
    ]
}

fn say(text: &str) -> SessionUpdate {
    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
        text,
    ))))
}

fn compact_command() -> SessionUpdate {
    SessionUpdate::AvailableCommandsUpdate(AvailableCommandsUpdate::new(vec![
        AvailableCommand::new("compact", "Compacta"),
    ]))
}

#[tokio::main]
async fn main() -> agent_client_protocol::Result<()> {
    let state = Arc::new(Mutex::new(("fast".to_owned(), "medium".to_owned())));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let script = !args.is_empty();
    let value = |flag: &str| {
        args.iter()
            .find_map(|a| a.strip_prefix(flag).map(str::to_owned))
    };
    let quota = args.iter().any(|a| a == "--quota");
    let fail_session = args.iter().any(|a| a == "--fail-session");
    let inline_image = args.iter().any(|a| a == "--image");
    let tool_image = args.iter().any(|a| a == "--tool-image");
    let ignore_config = value("--ignore-config=");
    let delay: Option<u64> = value("--delay=").and_then(|v| v.parse().ok());
    let quota_once = value("--quota-once=");
    let touch = value("--touch=");
    let compact = args.iter().any(|a| a == "--compact");
    let log = value("--log=");
    let usage: Option<(u64, u64)> = value("--usage=").and_then(|v| {
        let (used, size) = v.split_once('/')?;
        Some((used.parse().ok()?, size.parse().ok()?))
    });
    let load = args.iter().any(|a| a == "--load");
    // `--steer`: o turno só termina quando chega uma mensagem por `_session/steering`.
    let steer = args.iter().any(|a| a == "--steer");
    let waiting = Arc::new(Mutex::new(None::<tokio::sync::oneshot::Sender<String>>));
    let waiting_prompt = Arc::clone(&waiting);
    let sessions = Arc::new(Mutex::new(0u32));
    let session_cwd = Arc::new(Mutex::new(std::path::PathBuf::from(".")));
    let load_cwd = Arc::clone(&session_cwd);
    let new_cwd = Arc::clone(&session_cwd);
    let prompt_cwd = Arc::clone(&session_cwd);
    let loaded = Arc::clone(&sessions);
    let prompt_state = Arc::clone(&state);
    let init_state = Arc::clone(&state);
    let load_state = Arc::clone(&state);
    let set_state = Arc::clone(&state);
    Agent
        .v1()
        .name("mock")
        .on_receive_request(
            async move |request: InitializeRequest, responder, _| {
                let mut response = InitializeResponse::new(request.protocol_version)
                    .agent_capabilities(AgentCapabilities::new().load_session(load));
                if steer {
                    let meta = serde_json::json!({"steering": {"supported": true}});
                    response.meta = meta.as_object().cloned();
                }
                responder.respond(response)
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: LoadSessionRequest, responder, connection| {
                *load_cwd.lock().unwrap() = request.cwd.clone();
                // Repete um trecho antigo, que não pode virar resposta do turno novo.
                // A sessão retomada ocupa o primeiro id deste processo.
                *loaded.lock().unwrap() += 1;
                let id = request.session_id;
                if compact {
                    connection.send_notification(SessionNotification::new(
                        id.clone(),
                        compact_command(),
                    ))?;
                }
                connection.send_notification(SessionNotification::new(id, say("REPETIDO")))?;
                let (m, e) = load_state.lock().unwrap().clone();
                responder.respond(LoadSessionResponse::new().config_options(config_options(&m, &e)))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: NewSessionRequest, responder, connection| {
                if fail_session {
                    return responder
                        .respond_with_error(Error::new(-32000, "Authentication required"));
                }
                *new_cwd.lock().unwrap() = request.cwd.clone();
                let (m, e) = init_state.lock().unwrap().clone();
                let mut count = sessions.lock().unwrap();
                *count += 1;
                let id = format!("mock-session-{count}");
                if compact {
                    connection.send_notification(SessionNotification::new(
                        id.clone(),
                        compact_command(),
                    ))?;
                }
                responder
                    .respond(NewSessionResponse::new(id).config_options(config_options(&m, &e)))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: SetSessionConfigOptionRequest, responder, _| {
                let mut guard = set_state.lock().unwrap();
                if let Some(val) = request.value.as_value_id()
                    && ignore_config.as_deref() != Some(val.0.as_ref())
                {
                    match request.config_id.0.as_ref() {
                        "model" => guard.0 = val.0.to_string(),
                        "effort" => guard.1 = val.0.to_string(),
                        _ => {}
                    }
                }
                let opts = config_options(&guard.0, &guard.1);
                responder.respond(SetSessionConfigOptionResponse::new(opts))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: PromptRequest, responder, connection| {
                if let Ok(path) = std::env::var("FLUX_TEST_PROMPT_CAPTURE") {
                    let _ = std::fs::write(path, serde_json::to_vec(&request.prompt).unwrap());
                }
                let id = request.session_id;
                let client = connection.clone();
                if steer {
                    let (sender, received) = tokio::sync::oneshot::channel();
                    *waiting_prompt.lock().unwrap() = Some(sender);
                    return connection.spawn(async move {
                        client.send_notification(SessionNotification::new(
                            id.clone(),
                            say("trabalhando. "),
                        ))?;
                        let text = received.await.unwrap_or_default();
                        client.send_notification(SessionNotification::new(
                            id.clone(),
                            say(&format!("recebi: {text}")),
                        ))?;
                        responder.respond(PromptResponse::new(StopReason::EndTurn))
                    });
                }
                if script {
                    if let Some(ms) = delay {
                        std::thread::sleep(std::time::Duration::from_millis(ms));
                    }
                    let text = match request.prompt.first() {
                        Some(ContentBlock::Text(text)) => text.text.clone(),
                        _ => String::new(),
                    };
                    if let Some(path) = &log {
                        let model = prompt_state.lock().unwrap().0.clone();
                        let line = serde_json::json!({
                            "session": id.0.as_ref(), "model": model, "text": text,
                        });
                        let mut file = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(path)
                            .unwrap();
                        writeln!(file, "{line}").unwrap();
                    }
                    let quota_hit = quota
                        || quota_once.as_ref().is_some_and(|path| {
                            if std::path::Path::new(path).exists() {
                                false
                            } else {
                                let _ = std::fs::write(path, "1");
                                true
                            }
                        });
                    if quota_hit {
                        return responder.respond_with_error(Error::new(-32003, "Quota exceeded"));
                    }
                    if let Some(name) = &touch {
                        let cwd = prompt_cwd.lock().unwrap().clone();
                        std::fs::write(cwd.join(name), "local\n").unwrap();
                    }
                    if let Some((used, size)) = usage {
                        let used = if text == "/compact" { 100 } else { used };
                        client.send_notification(SessionNotification::new(
                            id.clone(),
                            SessionUpdate::UsageUpdate(UsageUpdate::new(used, size)),
                        ))?;
                    }
                    if tool_image {
                        let content = ContentBlock::Image(agent_client_protocol::v1::schema::ImageContent::new(
                            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgYGAAAAAEAAH2FzhVAAAAAElFTkSuQmCC",
                            "image/png",
                        ));
                        client.send_notification(SessionNotification::new(id.clone(),
                            SessionUpdate::ToolCall(agent_client_protocol::v1::schema::ToolCall::new("image-tool","Tool mockup").content(vec![content.into()]))
                        ))?;
                    }
                    let reply = if text.starts_with("Resuma esta conversa") {
                        "RESUMO-DO-AGENTE"
                    } else {
                        "ok"
                    };
                    client.send_notification(SessionNotification::new(id.clone(), say(reply)))?;
                    if inline_image {
                        client.send_notification(SessionNotification::new(id,
                            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Image(
                                agent_client_protocol::v1::schema::ImageContent::new(
                                    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgYGAAAAAEAAH2FzhVAAAAAElFTkSuQmCC",
                                    "image/png",
                                )
                            )))
                        ))?;
                    }
                    return responder.respond(PromptResponse::new(StopReason::EndTurn));
                }
                connection.spawn(async move {
                    client.send_notification(SessionNotification::new(id.clone(), say("Vou ")))?;
                    client
                        .send_notification(SessionNotification::new(id.clone(), say("rodar.")))?;
                    let call = ToolCallUpdate::new(
                        "call-1",
                        ToolCallUpdateFields::new()
                            .title("cargo test".to_string())
                            .kind(ToolKind::Execute),
                    );
                    let options = vec![
                        PermissionOption::new("sim", "Sim", PermissionOptionKind::AllowOnce),
                        PermissionOption::new("nao", "Não", PermissionOptionKind::RejectOnce),
                    ];
                    let answer = client
                        .send_request(RequestPermissionRequest::new(id.clone(), call, options))
                        .block_task()
                        .await?;
                    let chosen = match answer.outcome {
                        RequestPermissionOutcome::Selected(chosen) => {
                            chosen.option_id.0.to_string()
                        }
                        _ => "cancelado".into(),
                    };
                    client.send_notification(SessionNotification::new(id, say(&chosen)))?;
                    responder.respond(PromptResponse::new(StopReason::EndTurn))
                })
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: UntypedMessage, responder, _| {
                assert_eq!(request.method, "_session/steering");
                let text = request.params["prompt"][0]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let outcome = match waiting.lock().unwrap().take() {
                    Some(turn) => {
                        let _ = turn.send(text);
                        "injected"
                    }
                    None => "promptRequired",
                };
                responder.respond(serde_json::json!({"outcome": outcome}))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_to(Stdio::new())
        .await
}
