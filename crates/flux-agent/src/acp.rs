//! O SDK falando ACP em stdio, como qualquer outro agente do Flux.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use agent_client_protocol::{
    Agent as AcpAgent, Client, Stdio, UntypedMessage,
    v1::ConnectionTo,
    v1::schema::{
        AgentCapabilities, AvailableCommand, AvailableCommandsUpdate, CancelNotification,
        ConfigOptionUpdate, ContentBlock, ContentChunk, InitializeRequest, InitializeResponse,
        LoadSessionRequest, LoadSessionResponse, McpServer as AcpServer, NewSessionRequest,
        NewSessionResponse, PermissionOption, PermissionOptionKind, PromptRequest, PromptResponse,
        RequestPermissionOutcome, RequestPermissionRequest, SessionConfigOption,
        SessionConfigOptionCategory, SessionConfigSelectOption, SessionId, SessionNotification,
        SessionUpdate, SetSessionConfigOptionRequest, SetSessionConfigOptionResponse, StopReason,
        TextContent, ToolCall, ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields, ToolKind,
        UsageUpdate,
    },
};
use flux_protocol::tr;
use serde_json::json;
use tokio::sync::Notify;

use crate::{
    Agent, ApiError, Approver, Event, Inbox, McpServer, Model, Options, Outcome, api, auth,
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
    /// Quando as contas mudaram pela última vez, e qual delas o agente está usando.
    login: Mutex<Option<std::time::SystemTime>>,
    account: Mutex<String>,
    cancel: Notify,
    inbox: Arc<Mutex<Inbox>>,
}

#[derive(Default)]
struct State {
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    models: Mutex<Vec<Model>>,
    /// As contas de quando a lista foi lida: mudaram, ela vale de novo.
    listed_at: Mutex<Option<std::time::SystemTime>>,
}

impl State {
    /// Registra uma conversa e devolve as opções dela.
    async fn open(
        &self,
        id: Option<String>,
        root: PathBuf,
        servers: Vec<AcpServer>,
    ) -> (String, Vec<SessionConfigOption>) {
        load_models(self).await;
        let settings = Settings {
            root,
            model: chosen_model(&self.models.lock().unwrap()),
            effort: "medium".into(),
            servers: stdio_servers(servers),
        };
        let options = self.options(&settings);
        let mut sessions = self.sessions.lock().unwrap();
        let id = id.unwrap_or_else(|| new_session_id(sessions.len() + 1));
        sessions.insert(
            id.clone(),
            Arc::new(Session {
                settings: Mutex::new(settings),
                agent: Default::default(),
                login: Mutex::new(login_stamp()),
                account: Default::default(),
                cancel: Notify::new(),
                inbox: Default::default(),
            }),
        );
        (id, options)
    }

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

/// Conversas sem uso há mais que isto são apagadas.
const SESSION_DAYS: u64 = 60;

fn session_file(id: &SessionId) -> PathBuf {
    auth::home().join("sessions").join(format!("{}.json", id.0))
}

/// Um id que ainda não foi usado por nenhum processo: a conversa fica em disco.
fn new_session_id(count: usize) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("flux-{now}-{}-{count}", std::process::id())
}

/// O id vira nome de arquivo: só o que este agente gera.
fn saved_session(id: &SessionId) -> bool {
    id.0.starts_with("flux-")
        && id.0.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && session_file(id).is_file()
}

fn forget_old_sessions() {
    let limit = std::time::Duration::from_secs(SESSION_DAYS * 24 * 60 * 60);
    let entries = std::fs::read_dir(auth::home().join("sessions"));
    for entry in entries.into_iter().flatten().flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > limit));
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Muda quando o usuário entra ou sai de uma conta.
fn login_stamp() -> Option<std::time::SystemTime> {
    std::fs::metadata(auth::home().join("auth"))
        .ok()?
        .modified()
        .ok()
}

async fn load_models(state: &State) {
    let stamp = login_stamp();
    let same = std::mem::replace(&mut *state.listed_at.lock().unwrap(), stamp) == stamp;
    if same && !state.models.lock().unwrap().is_empty() {
        return;
    }
    let models = api::account_models(&auth::home()).await;
    *state.models.lock().unwrap() = models;
}

/// A escolha como está na lista; uma sem a conta (gravada antes) casa com a primeira que a tiver.
fn listed(models: &[Model], choice: &str) -> Option<Model> {
    models
        .iter()
        .find(|m| m.id == choice)
        .or_else(|| {
            models
                .iter()
                .find(|m| m.id.split_once(':').is_some_and(|(_, id)| id == choice))
        })
        .cloned()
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
    load_models(state).await;
    if auth::connections(&auth::home()).is_empty() {
        forward(
            connection,
            id,
            Event::Text(tr!(
                "O Flux experimental ainda não está conectado. Conecte uma conta nas \
                 Configurações, ou rode o comando abaixo, e mande a mensagem de novo.",
                "Flux experimental is not connected yet. Connect an account in Settings, \
                 or run the command below, and send the message again."
            )),
        );
        let cli = std::env::current_exe()?;
        let login = format!("\n\n```sh\n\"{}\" agent login\n```\n", cli.display());
        forward(connection, id, Event::Text(&login));
        return Ok(StopReason::EndTurn);
    }
    let (choice, model, effort, root, servers) = {
        let mut settings = session.settings.lock().unwrap();
        let models = state.models.lock().unwrap();
        let mut model = listed(&models, &settings.model);
        if model.is_none() {
            // Sem escolha, ou a conta dela saiu: vale a das Configurações, se houver.
            model = listed(&models, &chosen_model(&models));
        }
        settings.model = model.as_ref().map(|m| m.id.clone()).unwrap_or_default();
        drop(models);
        // A lista pode ter mudado depois de abrir a conversa.
        connection.send_notification(SessionNotification::new(
            id.clone(),
            SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(state.options(&settings))),
        ))?;
        (
            settings.model.clone(),
            model,
            settings.effort.clone(),
            settings.root.clone(),
            settings.servers.clone(),
        )
    };
    let selected = match &model {
        Some(_) => api::connect_to(&auth::home(), &choice)?,
        None => None,
    };
    let (Some(model), Some((api, bare))) = (model, selected) else {
        forward(
            connection,
            id,
            Event::Text(tr!(
                "Escolha um modelo no seletor de modelos e mande a mensagem de novo.",
                "Pick a model in the model selector and send the message again."
            )),
        );
        return Ok(StopReason::EndTurn);
    };
    let account = choice.split(':').next().unwrap_or_default().to_owned();
    let previous = std::mem::replace(&mut *session.account.lock().unwrap(), account.clone());
    if let Some(agent) = slot.as_mut() {
        if changed || previous != account {
            agent.set_api(api, previous != account);
        }
    } else {
        let mut agent = Agent::with_api(api, Options::new(bare.clone(), root));
        for server in &servers {
            if let Err(error) = agent.connect(server).await {
                forward(connection, id, Event::Notice(&format!("{error:#}")));
            }
        }
        if let Err(error) = agent.persist_to(session_file(id)) {
            forward(connection, id, Event::Notice(&format!("{error:#}")));
        }
        *slot = Some(agent);
    }
    let agent = slot.as_mut().expect("criado acima");
    agent.inbox = session.inbox.clone();
    agent.options.model = bare;
    agent.options.delegate_as = Some(choice);
    agent.options.effort = Some(model.fit_effort(&effort));
    // A janela do provedor; sem ela, a padrão do SDK.
    let window = std::env::var("FLUX_AGENT_WINDOW")
        .ok()
        .and_then(|w| w.parse().ok())
        .or(model.window);
    if let Some(window) = window {
        agent.options.window = window;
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
    let stop = tokio::select! {
        stop = work => stop,
        () = session.cancel.notified() => Ok(StopReason::Cancelled),
    };
    session.inbox.lock().unwrap().close();
    stop
}

/// Não há modelo padrão: vale só o que o usuário escolheu, e se a conta ainda o tiver.
fn chosen_model(models: &[Model]) -> String {
    auth::chosen_model()
        .and_then(|id| listed(models, &id).map(|m| m.id))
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

fn announce_commands(
    client: &ConnectionTo<Client>,
    id: String,
) -> Result<(), agent_client_protocol::Error> {
    client.send_notification(SessionNotification::new(
        id,
        SessionUpdate::AvailableCommandsUpdate(AvailableCommandsUpdate::new(vec![
            AvailableCommand::new(
                "compact",
                tr!("Resume a conversa", "Summarize the conversation"),
            ),
        ])),
    ))
}

/// Atende o Flux até o fim da entrada.
pub async fn serve() -> anyhow::Result<()> {
    let state = Arc::new(State::default());
    let (new_state, set_state, prompt_state, cancel_state) =
        (state.clone(), state.clone(), state.clone(), state.clone());
    let load_state = state.clone();
    let steer_state = state.clone();
    AcpAgent
        .v1()
        .name("flux")
        .on_receive_request(
            async move |request: InitializeRequest, responder, _| {
                let steering = json!({"steering": {"supported": true}});
                responder.respond(
                    InitializeResponse::new(request.protocol_version)
                        .agent_capabilities(AgentCapabilities::new().load_session(true))
                        .meta(steering.as_object().cloned()),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: NewSessionRequest, responder, connection| {
                let state = new_state.clone();
                let client = connection.clone();
                connection.spawn(async move {
                    forget_old_sessions();
                    let (id, options) = state.open(None, request.cwd, request.mcp_servers).await;
                    announce_commands(&client, id.clone())?;
                    responder.respond(NewSessionResponse::new(id).config_options(options))
                })
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: LoadSessionRequest, responder, connection| {
                let state = load_state.clone();
                let client = connection.clone();
                connection.spawn(async move {
                    // Sem o arquivo, o Flux abre outra e reenvia o histórico dele.
                    if !saved_session(&request.session_id) {
                        return responder
                            .respond_with_error(agent_client_protocol::Error::invalid_params());
                    }
                    let id = request.session_id.0.to_string();
                    let (id, options) =
                        state.open(Some(id), request.cwd, request.mcp_servers).await;
                    announce_commands(&client, id)?;
                    responder.respond(LoadSessionResponse::new().config_options(options))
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
        .on_receive_request(
            async move |request: UntypedMessage, responder, _| {
                if request.method != "_session/steering" {
                    return responder
                        .respond_with_error(agent_client_protocol::Error::method_not_found());
                }
                let params = request.params;
                let session = params["sessionId"]
                    .as_str()
                    .and_then(|id| steer_state.session(&SessionId::new(id.to_owned())));
                let text = serde_json::from_value::<Vec<ContentBlock>>(params["prompt"].clone())
                    .map(|blocks| prompt_text(&blocks))
                    .unwrap_or_default();
                let injected = session.is_some_and(|session| {
                    !text.is_empty() && session.inbox.lock().unwrap().push(text)
                });
                let outcome = if injected {
                    "injected"
                } else {
                    "promptRequired"
                };
                responder.respond(json!({"outcome": outcome}))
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
