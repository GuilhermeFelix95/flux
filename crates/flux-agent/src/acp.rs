//! O SDK falando ACP em stdio, como qualquer outro agente do Flux.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use agent_client_protocol::{
    Agent as AcpAgent, Client, Stdio,
    v1::ConnectionTo,
    v1::schema::{
        AgentCapabilities, AvailableCommand, AvailableCommandsUpdate, CancelNotification,
        ConfigOptionUpdate, ContentBlock, ContentChunk, InitializeRequest, InitializeResponse,
        McpServer as AcpServer, NewSessionRequest, NewSessionResponse, PermissionOption,
        PermissionOptionKind, PromptRequest, PromptResponse, RequestPermissionOutcome,
        RequestPermissionRequest, SessionConfigOption, SessionConfigOptionCategory,
        SessionConfigSelectOption, SessionId, SessionNotification, SessionUpdate,
        SetSessionConfigOptionRequest, SetSessionConfigOptionResponse, StopReason, TextContent,
        ToolCall, ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields, ToolKind, UsageUpdate,
    },
};
use flux_protocol::tr;
use tokio::sync::Notify;

use crate::{
    Agent, Api, ApiError, Approver, Auth, Event, McpServer, Model, Options, Outcome, auth,
};

const EFFORTS: [&str; 3] = ["low", "medium", "high"];

struct Settings {
    root: PathBuf,
    model: String,
    effort: String,
    servers: Vec<McpServer>,
}

struct Session {
    settings: Mutex<Settings>,
    /// Criado na primeira mensagem: o usuário pode entrar na conta depois de abrir a conversa.
    agent: tokio::sync::Mutex<Option<Agent>>,
    /// Quando a credencial que o agente usa foi gravada.
    login: Mutex<Option<std::time::SystemTime>>,
    cancel: Notify,
}

#[derive(Default)]
struct State {
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    models: Mutex<Vec<Model>>,
}

impl State {
    fn session(&self, id: &SessionId) -> Option<Arc<Session>> {
        self.sessions.lock().unwrap().get(id.0.as_ref()).cloned()
    }

    fn options(&self, settings: &Settings) -> Vec<SessionConfigOption> {
        let models = self.models.lock().unwrap();
        let mut options = Vec::new();
        if !models.is_empty() {
            let choices: Vec<_> = models
                .iter()
                .map(|m| SessionConfigSelectOption::new(m.id.clone(), m.name.clone()))
                .collect();
            options.push(
                SessionConfigOption::select("model", "Model", settings.model.clone(), choices)
                    .category(SessionConfigOptionCategory::Model),
            );
        }
        let efforts: Vec<_> = EFFORTS
            .iter()
            .map(|e| SessionConfigSelectOption::new(*e, *e))
            .collect();
        options.push(
            SessionConfigOption::select("effort", "Effort", settings.effort.clone(), efforts)
                .category(SessionConfigOptionCategory::ThoughtLevel),
        );
        options
    }
}

fn api() -> anyhow::Result<Option<Api>> {
    let path = auth::auth_file();
    Ok(match Auth::load(&path)? {
        Some(auth) => Some(Api::new(auth)?.persist_to(path)),
        None => None,
    })
}

/// Muda quando o usuário entra com outra conta.
fn login_stamp() -> Option<std::time::SystemTime> {
    std::fs::metadata(auth::auth_file()).ok()?.modified().ok()
}

async fn load_models(state: &State) {
    if !state.models.lock().unwrap().is_empty() {
        return;
    }
    if let Ok(Some(mut api)) = api()
        && let Ok(models) = api.models().await
    {
        *state.models.lock().unwrap() = models;
    }
}

fn chunk(text: &str) -> ContentChunk {
    ContentChunk::new(ContentBlock::Text(TextContent::new(text)))
}

/// Só servidores stdio: é o que o Flux entrega.
fn stdio_servers(servers: Vec<AcpServer>) -> Vec<McpServer> {
    servers
        .into_iter()
        .filter_map(|server| match server {
            AcpServer::Stdio(s) => Some(McpServer {
                name: s.name,
                command: s.command,
                args: s.args,
                env: s.env.into_iter().map(|v| (v.name, v.value)).collect(),
            }),
            _ => None,
        })
        .collect()
}

fn tool_kind(kind: &str) -> ToolKind {
    match kind {
        "read" => ToolKind::Read,
        "edit" => ToolKind::Edit,
        "other" => ToolKind::Other,
        _ => ToolKind::Execute,
    }
}

struct Permission {
    connection: ConnectionTo<Client>,
    session: SessionId,
}

impl Approver for Permission {
    async fn approve(&self, id: &str, title: &str, kind: &str) -> bool {
        let call = ToolCallUpdate::new(
            id.to_owned(),
            ToolCallUpdateFields::new()
                .title(title.to_owned())
                .kind(tool_kind(kind)),
        );
        let options = vec![
            PermissionOption::new(
                "allow",
                tr!("Permitir", "Allow"),
                PermissionOptionKind::AllowOnce,
            ),
            PermissionOption::new(
                "deny",
                tr!("Negar", "Deny"),
                PermissionOptionKind::RejectOnce,
            ),
        ];
        let request = RequestPermissionRequest::new(self.session.clone(), call, options);
        let answer = self.connection.send_request(request).block_task().await;
        matches!(
            answer.map(|a| a.outcome),
            Ok(RequestPermissionOutcome::Selected(chosen)) if chosen.option_id.0.as_ref() == "allow"
        )
    }
}

fn forward(connection: &ConnectionTo<Client>, session: &SessionId, event: Event) {
    let update = match event {
        Event::Text(text) => SessionUpdate::AgentMessageChunk(chunk(text)),
        Event::Thought(text) => SessionUpdate::AgentThoughtChunk(chunk(text)),
        Event::ToolStarted { id, title, kind } => SessionUpdate::ToolCall(
            ToolCall::new(id.to_owned(), title.to_owned())
                .kind(tool_kind(kind))
                .status(ToolCallStatus::InProgress),
        ),
        Event::ToolFinished { id, failed, .. } => {
            SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                id.to_owned(),
                ToolCallUpdateFields::new().status(if failed {
                    ToolCallStatus::Failed
                } else {
                    ToolCallStatus::Completed
                }),
            ))
        }
        Event::Context { used, window, .. } => {
            SessionUpdate::UsageUpdate(UsageUpdate::new(used, window))
        }
        Event::Notice(text) => SessionUpdate::AgentThoughtChunk(chunk(text)),
    };
    let _ = connection.send_notification(SessionNotification::new(session.clone(), update));
}

/// Uma mensagem do usuário; devolve por que o turno parou.
async fn turn(
    state: &State,
    session: &Session,
    id: &SessionId,
    prompt: &str,
    connection: &ConnectionTo<Client>,
) -> anyhow::Result<StopReason> {
    let mut slot = session.agent.lock().await;
    let stamp = login_stamp();
    let changed = std::mem::replace(&mut *session.login.lock().unwrap(), stamp) != stamp;
    if changed {
        state.models.lock().unwrap().clear();
        load_models(state).await;
        let mut settings = session.settings.lock().unwrap();
        let models = state.models.lock().unwrap();
        if !models.iter().any(|m| m.id == settings.model) {
            // O modelo era da conta anterior.
            settings.model = chosen_model(&models);
        }
        drop(models);
        connection.send_notification(SessionNotification::new(
            id.clone(),
            SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(state.options(&settings))),
        ))?;
        if let (Some(agent), Some(api)) = (slot.as_mut(), api()?) {
            agent.set_api(api);
        }
    }
    if slot.is_none() {
        let Some(mut api) = api()? else {
            forward(
                connection,
                id,
                Event::Text(tr!(
                    "O Flux experimental ainda não está conectado. Rode o comando abaixo em um \
                     terminal, escolha a chave de API ou o ChatGPT e mande a mensagem de novo.",
                    "Flux experimental is not connected yet. Run the command below in a \
                     terminal, pick an API key or ChatGPT and send the message again."
                )),
            );
            let cli = std::env::current_exe()?;
            let login = format!("\n\n```sh\n\"{}\" agent login\n```\n", cli.display());
            forward(connection, id, Event::Text(&login));
            return Ok(StopReason::EndTurn);
        };
        if state.models.lock().unwrap().is_empty() {
            *state.models.lock().unwrap() = api.models().await?;
        }
        let options = {
            let mut settings = session.settings.lock().unwrap();
            if settings.model.is_empty() {
                // Pode ter sido escolhido nas Configurações depois de abrir a conversa.
                settings.model = chosen_model(&state.models.lock().unwrap());
            }
            if settings.model.is_empty() {
                // A conta pode ter sido ligada depois de abrir a conversa: manda a lista agora.
                connection.send_notification(SessionNotification::new(
                    id.clone(),
                    SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(
                        state.options(&settings),
                    )),
                ))?;
                forward(
                    connection,
                    id,
                    Event::Text(tr!(
                        "Escolha um modelo no seletor de modelos e mande a mensagem de novo.",
                        "Pick a model in the model selector and send the message again."
                    )),
                );
                return Ok(StopReason::EndTurn);
            }
            Options::new(settings.model.clone(), settings.root.clone())
        };
        let mut agent = Agent::with_api(api, options);
        let servers = session.settings.lock().unwrap().servers.clone();
        for server in &servers {
            if let Err(error) = agent.connect(server).await {
                forward(connection, id, Event::Notice(&format!("{error:#}")));
            }
        }
        *slot = Some(agent);
    }
    let agent = slot.as_mut().expect("criado acima");
    {
        let settings = session.settings.lock().unwrap();
        if settings.model.is_empty() {
            forward(
                connection,
                id,
                Event::Text(tr!(
                    "Escolha um modelo no seletor de modelos e mande a mensagem de novo.",
                    "Pick a model in the model selector and send the message again."
                )),
            );
            return Ok(StopReason::EndTurn);
        }
        agent.options.model = settings.model.clone();
        let model = state
            .models
            .lock()
            .unwrap()
            .iter()
            .find(|m| m.id == settings.model)
            .cloned();
        if let Some(model) = model {
            if let Some(window) = model.window {
                agent.options.window = window;
            }
            agent.options.effort = Some(model.fit_effort(&settings.effort));
        } else {
            agent.options.effort = Some(settings.effort.clone());
        }
        if let Some(window) = std::env::var("FLUX_AGENT_WINDOW")
            .ok()
            .and_then(|w| w.parse().ok())
        {
            agent.options.window = window;
        }
    }
    let permission = Permission {
        connection: connection.clone(),
        session: id.clone(),
    };
    let mut emit = |event: Event| forward(connection, id, event);
    let work = async {
        if prompt.trim() == "/compact" {
            agent.compact(&mut emit).await?;
            return Ok(StopReason::EndTurn);
        }
        Ok(match agent.run(prompt, &permission, &mut emit).await? {
            Outcome::Done => StopReason::EndTurn,
            Outcome::Truncated => StopReason::MaxTokens,
        })
    };
    tokio::select! {
        stop = work => stop,
        () = session.cancel.notified() => Ok(StopReason::Cancelled),
    }
}

/// Não há modelo padrão: vale só o que o usuário escolheu, e se a conta ainda o tiver.
fn chosen_model(models: &[Model]) -> String {
    auth::chosen_model()
        .filter(|id| models.is_empty() || models.iter().any(|m| &m.id == id))
        .unwrap_or_default()
}

fn prompt_text(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(text.text.as_str()),
            ContentBlock::ResourceLink(link) => Some(link.uri.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Atende o Flux até o fim da entrada.
pub async fn serve() -> anyhow::Result<()> {
    let state = Arc::new(State::default());
    let (new_state, set_state, prompt_state, cancel_state) =
        (state.clone(), state.clone(), state.clone(), state.clone());
    AcpAgent
        .v1()
        .name("flux")
        .on_receive_request(
            async move |request: InitializeRequest, responder, _| {
                responder.respond(
                    InitializeResponse::new(request.protocol_version)
                        .agent_capabilities(AgentCapabilities::new()),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: NewSessionRequest, responder, connection| {
                let state = new_state.clone();
                let client = connection.clone();
                connection.spawn(async move {
                    load_models(&state).await;
                    let settings = Settings {
                        root: request.cwd,
                        model: chosen_model(&state.models.lock().unwrap()),
                        effort: "medium".into(),
                        servers: stdio_servers(request.mcp_servers),
                    };
                    let options = state.options(&settings);
                    let id = {
                        let mut sessions = state.sessions.lock().unwrap();
                        let id = format!("flux-{}-{}", std::process::id(), sessions.len() + 1);
                        sessions.insert(
                            id.clone(),
                            Arc::new(Session {
                                settings: Mutex::new(settings),
                                agent: Default::default(),
                                login: Mutex::new(login_stamp()),
                                cancel: Notify::new(),
                            }),
                        );
                        id
                    };
                    client.send_notification(SessionNotification::new(
                        id.clone(),
                        SessionUpdate::AvailableCommandsUpdate(AvailableCommandsUpdate::new(vec![
                            AvailableCommand::new(
                                "compact",
                                tr!("Resume a conversa", "Summarize the conversation"),
                            ),
                        ])),
                    ))?;
                    responder.respond(NewSessionResponse::new(id).config_options(options))
                })
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: SetSessionConfigOptionRequest, responder, _| {
                let Some(session) = set_state.session(&request.session_id) else {
                    return responder
                        .respond_with_error(agent_client_protocol::Error::invalid_params());
                };
                let mut settings = session.settings.lock().unwrap();
                if let Some(value) = request.value.as_value_id() {
                    match request.config_id.0.as_ref() {
                        "model" => settings.model = value.0.to_string(),
                        "effort" => settings.effort = value.0.to_string(),
                        _ => {}
                    }
                }
                responder.respond(SetSessionConfigOptionResponse::new(
                    set_state.options(&settings),
                ))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: PromptRequest, responder, connection| {
                let state = prompt_state.clone();
                let Some(session) = state.session(&request.session_id) else {
                    return responder
                        .respond_with_error(agent_client_protocol::Error::invalid_params());
                };
                let client = connection.clone();
                connection.spawn(async move {
                    let prompt = prompt_text(&request.prompt);
                    match turn(&state, &session, &request.session_id, &prompt, &client).await {
                        Ok(stop) => responder.respond(PromptResponse::new(stop)),
                        Err(error) => {
                            let quota = error.downcast_ref::<ApiError>().is_some_and(|e| e.quota);
                            // -32003 faz o Flux trocar para a conta reserva.
                            responder.respond_with_error(agent_client_protocol::Error::new(
                                if quota { -32003 } else { -32603 },
                                format!("{error:#}"),
                            ))
                        }
                    }
                })
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_notification(
            async move |request: CancelNotification, _| {
                if let Some(session) = cancel_state.session(&request.session_id) {
                    session.cancel.notify_waiters();
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_to(Stdio::new())
        .await?;
    Ok(())
}
