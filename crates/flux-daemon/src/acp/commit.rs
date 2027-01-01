//! Mensagem de commit pedida em segundo plano: sessão descartável, sem histórico,
//! sem ferramentas e numa pasta vazia. O daemon entrega o contexto pronto.

use super::*;
use flux_protocol::{tr, trf};

const TIMEOUT: Duration = Duration::from_secs(90);

const PROMPT: &str = "Escreva a mensagem de commit para as alterações abaixo, seguindo o padrão \
dos commits recentes. Não use ferramentas. Responda somente com a mensagem, dentro de um bloco \
de código.";

impl Hub {
    pub(crate) async fn commit_message(
        &self,
        daemon: &Arc<Daemon>,
        thread_id: &str,
    ) -> Result<String> {
        let (provider_id, ws_path) = {
            let db = daemon.db();
            let (provider, ws): (String, String) = db
                .query_row(
                    "SELECT t.provider_id, b.workspace_id FROM agent_threads t
                     JOIN blocks b ON b.id = t.block_id WHERE t.id = ?1",
                    [thread_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .context(tr!("conversa não encontrada", "chat not found"))?;
            (provider, workspace::find(&db, &ws)?.path)
        };
        // A mensagem descreve a pasta em que a conversa trabalha, a que o painel mostra.
        let ws_path = daemon
            .agent_dirs
            .place(thread_id, Path::new(&ws_path))
            .map_or(ws_path, |place| place.path);
        let provider = providers(daemon)
            .into_iter()
            .find(|p| p.id == provider_id)
            .context(tr!(
                "provedor da conversa indisponível",
                "the chat's provider is unavailable"
            ))?;
        let home = env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        ensure!(
            provider_env_is_isolated(&provider, &home),
            trf!(
                "o perfil {provider_id} aponta para a conta padrão; reconfigure a conta",
                "profile {provider_id} points to the default account; reconfigure the account"
            )
        );
        // O modelo é o da conversa; o raciocínio, o menor que o agente oferecer.
        let model = self
            .existing_session(thread_id)
            .and_then(|s| {
                let live = s.live();
                let option = live.config_options.iter().find(|o| o.category == "model");
                option.map(|o| o.current.clone())
            })
            .or_else(|| load_thread_config(&daemon.db(), thread_id, &provider_id).remove("model"));
        let context =
            spawn_blocking(move || crate::forge::commit_context(Path::new(&ws_path))).await??;
        let cwd = daemon.paths.runtime.join("commit-message");
        std::fs::create_dir_all(&cwd)?;
        let answer = tokio::time::timeout(
            TIMEOUT,
            ask(provider, cwd, model, format!("{PROMPT}\n\n{context}")),
        )
        .await
        .context(tr!(
            "o agente demorou demais para responder",
            "the agent took too long to respond"
        ))??;
        extract(&answer).context(tr!(
            "o agente não devolveu uma mensagem",
            "the agent did not return a message"
        ))
    }
}

async fn ask(
    provider: Provider,
    cwd: PathBuf,
    model: Option<String>,
    prompt: String,
) -> Result<String> {
    let (program, args) = provider
        .command
        .split_first()
        .context(tr!("comando do provedor vazio", "empty provider command"))?;
    let agent = AcpAgent::new(
        AcpAgentConfig::new(program)
            .args(args.iter().cloned())
            .envs(provider.env.clone()),
    );
    let answer = Arc::new(Mutex::new(String::new()));
    let chunks = Arc::clone(&answer);
    Client
        .v1()
        .name("flux-commit-message")
        .on_receive_notification(
            async move |notification: SessionNotification, _| {
                if let SessionUpdate::AgentMessageChunk(chunk) = &notification.update
                    && let ContentBlock::Text(text) = &chunk.content
                {
                    chunks
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push_str(&text.text);
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, connection| {
                connection.spawn(async move {
                    responder.respond(RequestPermissionResponse::new(outcome(
                        &request.options,
                        Some(false),
                    )))
                })
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, async |connection: ConnectionTo<Agent>| {
            connection
                .send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await?;
            let created = connection
                .send_request(NewSessionRequest::new(&cwd))
                .block_task()
                .await?;
            let id = created.session_id;
            let mut options = created
                .config_options
                .map(extract_config_options)
                .unwrap_or_default();
            if let Some(model) = &model
                && let Some(option) = options.iter().find(|o| o.category == "model")
                && option.current != *model
            {
                let request = SetSessionConfigOptionRequest::new(
                    id.clone(),
                    option.id.clone(),
                    model.as_str(),
                );
                if let Ok(res) = connection.send_request(request).block_task().await {
                    options = extract_config_options(res.config_options);
                }
            }
            if let Some(option) = options.iter().find(|o| o.category == "thought_level")
                && let Some(value) = lowest_effort(&option.options)
            {
                let request =
                    SetSessionConfigOptionRequest::new(id.clone(), option.id.clone(), value);
                let _ = connection.send_request(request).block_task().await;
            }
            connection
                .send_request(PromptRequest::new(
                    id,
                    vec![ContentBlock::Text(TextContent::new(prompt.clone()))],
                ))
                .block_task()
                .await?;
            Ok(())
        })
        .await?;
    let answer = answer.lock().unwrap_or_else(|e| e.into_inner()).clone();
    Ok(answer)
}

fn lowest_effort(choices: &[ConfigChoice]) -> Option<&str> {
    ["off", "none", "minimal", "low"]
        .iter()
        .find_map(|level| choices.iter().find(|c| c.value.eq_ignore_ascii_case(level)))
        .map(|c| c.value.as_str())
}

/// O bloco de código da resposta, ou a resposta inteira.
fn extract(text: &str) -> Option<String> {
    let body = match text.split_once("```") {
        // A primeira linha da cerca é a linguagem.
        Some((_, rest)) => rest
            .split_once('\n')
            .map_or("", |(_, body)| body)
            .split("```")
            .next()
            .unwrap_or_default(),
        None => text,
    };
    Some(body.trim().to_owned()).filter(|m| !m.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_the_fenced_message_and_the_lowest_effort() {
        assert_eq!(
            extract("Sugestão:\n```text\nui: card\n\nDetalhe.\n```\n").as_deref(),
            Some("ui: card\n\nDetalhe.")
        );
        assert_eq!(extract(" fix: x ").as_deref(), Some("fix: x"));
        assert_eq!(extract("  "), None);
        let choice = |v: &str| ConfigChoice {
            value: v.into(),
            name: v.into(),
        };
        let levels = [choice("high"), choice("low"), choice("off")];
        assert_eq!(lowest_effort(&levels), Some("off"));
        assert_eq!(lowest_effort(&[choice("high")]), None);
    }
}
