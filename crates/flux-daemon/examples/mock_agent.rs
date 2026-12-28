//! Agente ACP de mentira para os testes: pede permissão para rodar um comando.

use std::sync::{Arc, Mutex};

use agent_client_protocol::{
    Agent, Stdio,
    v1::schema::{
        AgentCapabilities, ContentBlock, ContentChunk, InitializeRequest, InitializeResponse,
        NewSessionRequest, NewSessionResponse, PermissionOption, PermissionOptionKind,
        PromptRequest, PromptResponse, RequestPermissionOutcome, RequestPermissionRequest,
        SessionConfigOption, SessionConfigOptionCategory, SessionConfigSelectOption,
        SessionNotification, SessionUpdate, SetSessionConfigOptionRequest,
        SetSessionConfigOptionResponse, StopReason, TextContent, ToolCallUpdate,
        ToolCallUpdateFields, ToolKind,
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

#[tokio::main]
async fn main() -> agent_client_protocol::Result<()> {
    let state = Arc::new(Mutex::new(("fast".to_owned(), "medium".to_owned())));
    let init_state = Arc::clone(&state);
    let set_state = Arc::clone(&state);
    Agent
        .v1()
        .name("mock")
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
            async move |_: NewSessionRequest, responder, _| {
                let (m, e) = init_state.lock().unwrap().clone();
                responder.respond(
                    NewSessionResponse::new("mock-session").config_options(config_options(&m, &e)),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: SetSessionConfigOptionRequest, responder, _| {
                let mut guard = set_state.lock().unwrap();
                if let Some(val) = request.value.as_value_id() {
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
        .connect_to(Stdio::new())
        .await
}
