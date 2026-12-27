//! Agente ACP de mentira para os testes: pede permissão para rodar um comando.

use agent_client_protocol::{
    Agent, Stdio,
    v1::schema::{
        AgentCapabilities, ContentBlock, ContentChunk, InitializeRequest, InitializeResponse,
        NewSessionRequest, NewSessionResponse, PermissionOption, PermissionOptionKind,
        PromptRequest, PromptResponse, RequestPermissionOutcome, RequestPermissionRequest,
        SessionNotification, SessionUpdate, StopReason, TextContent, ToolCallUpdate,
        ToolCallUpdateFields, ToolKind,
    },
};

fn say(text: &str) -> SessionUpdate {
    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
        text,
    ))))
}

#[tokio::main]
async fn main() -> agent_client_protocol::Result<()> {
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
                responder.respond(NewSessionResponse::new("mock-session"))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: PromptRequest, responder, connection| {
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
