//! Controle de contexto antes do turno e troca para o modelo reserva aprovado.
//! Regras em `specs/02-api-and-protocols.md` ("Contexto e modelo reserva").

use super::*;

/// Teto de referência; janelas menores informadas pelo provedor prevalecem.
const CONTEXT_CEILING: u64 = 400_000;
/// Margem: age a 85% do limite.
const TRIGGER_PERCENT: u64 = 85;
/// Aproximação usada só quando o provedor não informa uso.
const CHARS_PER_TOKEN: u64 = 4;
const SUMMARY_CHARS: usize = 16_000;
/// `-32003` (cota excedida), emitido por `codex-acp` e `claude-agent-acp`.
const QUOTA_ERROR: i32 = -32003;
const COMPACT: &str = "compact";
const SUMMARY_PROMPT: &str = "Resuma esta conversa para que outra sessão a continue: objetivo, \
    decisões, estado atual, arquivos alterados e pendências. Responda só com o resumo, sem usar \
    ferramentas.";

pub(super) fn is_quota(error: &agent_client_protocol::Error) -> bool {
    i32::from(error.code) == QUOTA_ERROR
}

fn limit(size: u64) -> u64 {
    if size == 0 {
        CONTEXT_CEILING
    } else {
        size.min(CONTEXT_CEILING)
    }
}

fn needs_room(used: u64, size: u64) -> bool {
    used >= limit(size) * TRIGGER_PERCENT / 100
}

/// Como o envio do turno deve seguir depois do controle de contexto.
pub(super) enum Ready {
    Send(String),
    Cancelled,
    Failed(agent_client_protocol::Error),
    Closed,
}

impl Session {
    /// Marca que a sessão ACP recomeçou: a estimativa de uso conta só daqui em diante.
    pub(super) fn mark_context_reset(&self, daemon: &Daemon, live: &Live) {
        self.store(daemon, live, "context_reset", &json!({}));
    }

    fn estimate(&self, daemon: &Daemon, number: u32, pending: &str) -> u64 {
        let chars = daemon
            .db()
            .query_row(
                "WITH mark AS (
                     SELECT e.id AS event, t.turn_number AS turn
                     FROM agent_events e JOIN agent_turns t ON t.id = e.turn_id
                     WHERE e.thread_id = ?1 AND e.kind = 'context_reset'
                     ORDER BY e.id DESC LIMIT 1
                 )
                 SELECT
                   (SELECT COALESCE(SUM(LENGTH(user_prompt)), 0) FROM agent_turns
                    WHERE thread_id = ?1 AND turn_number < ?2
                      AND turn_number >= COALESCE((SELECT turn FROM mark), 0))
                 + (SELECT COALESCE(SUM(LENGTH(payload)), 0) FROM agent_events
                    WHERE thread_id = ?1 AND id > COALESCE((SELECT event FROM mark), 0))",
                params![self.id, number],
                |row| row.get::<_, i64>(0),
            )
            .unwrap_or_default();
        (u64::try_from(chars).unwrap_or_default() + pending.len() as u64) / CHARS_PER_TOKEN
    }

    /// Turnos anteriores a `number`, para reenvio como texto.
    pub(super) fn past_turns(&self, daemon: &Daemon, number: u32) -> Vec<(u32, String, String)> {
        (|| -> rusqlite::Result<Vec<(u32, String, String)>> {
            let db = daemon.db();
            let mut query = db.prepare(
                "SELECT turn_number, user_prompt, assistant_text FROM agent_turns
                 WHERE thread_id = ?1 AND turn_number < ?2 ORDER BY turn_number",
            )?;
            let rows = query.query_map(params![self.id, number], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                ))
            })?;
            rows.collect()
        })()
        .unwrap_or_default()
    }

    fn notice(&self, daemon: &Daemon, message: String) {
        let mut live = self.live();
        self.event(daemon, &mut live, "notice", json!({"message": message}));
    }

    /// Perto do limite: compacta pelo comando nativo anunciado; sem ele (ou se não bastar),
    /// resume e abre outra sessão ACP levando resumo e histórico.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn make_room(
        &self,
        daemon: &Daemon,
        generation: u64,
        provider_id: &str,
        connection: &ConnectionTo<Agent>,
        id: &mut SessionId,
        root: &Path,
        text: String,
        commands: &mut mpsc::Receiver<Command>,
    ) -> Ready {
        let (number, used, size, native) = {
            let live = self.live();
            let Some(number) = live.turn.as_ref().map(|t| t.number) else {
                return Ready::Send(text);
            };
            let native = live
                .available_commands
                .iter()
                .any(|c| c.name == COMPACT && c.source == "agent");
            (number, live.context_used, live.context_size, native)
        };
        // Primeiro turno não tem o que compactar.
        if number <= 1 {
            return Ready::Send(text);
        }
        let estimated = used == 0;
        let used = if estimated {
            self.estimate(daemon, number, &text)
        } else {
            used + text.len() as u64 / CHARS_PER_TOKEN
        };
        if !needs_room(used, size) {
            return Ready::Send(text);
        }
        let measured = if estimated {
            "estimado (o provedor não informou o uso; não há garantia de teto)"
        } else {
            "informado pelo provedor"
        };
        let state = format!(
            "Contexto perto do limite: cerca de {used} de {} tokens, {measured}.",
            limit(size)
        );

        if native {
            self.notice(
                daemon,
                format!("{state} Pedindo a compactação nativa do provedor."),
            );
            self.live().context_used = 0;
            match self
                .silent(
                    daemon,
                    generation,
                    provider_id,
                    connection,
                    id,
                    "/compact",
                    commands,
                )
                .await
            {
                None => return Ready::Closed,
                Some(Ok((StopReason::Cancelled, _))) => return Ready::Cancelled,
                Some(Err(error)) if is_quota(&error) => return Ready::Failed(error),
                Some(Ok((StopReason::EndTurn, _))) => {
                    let live = self.live();
                    if !needs_room(live.context_used, live.context_size) {
                        self.mark_context_reset(daemon, &live);
                        return Ready::Send(text);
                    }
                }
                Some(_) => {}
            }
            self.notice(
                daemon,
                "A compactação nativa não liberou espaço suficiente.".into(),
            );
        }

        let summary = match self
            .silent(
                daemon,
                generation,
                provider_id,
                connection,
                id,
                SUMMARY_PROMPT,
                commands,
            )
            .await
        {
            None => return Ready::Closed,
            Some(Ok((StopReason::Cancelled, _))) => return Ready::Cancelled,
            Some(Err(error)) if is_quota(&error) => return Ready::Failed(error),
            Some(Ok((StopReason::EndTurn, summary))) => {
                summary.chars().take(SUMMARY_CHARS).collect::<String>()
            }
            Some(_) => String::new(),
        };
        match self
            .open(
                daemon,
                generation,
                provider_id,
                connection,
                root,
                None,
                None,
                true,
            )
            .await
        {
            Ok(new) => *id = new,
            Err(error) => return Ready::Failed(error),
        }
        {
            let mut live = self.live();
            live.context_used = 0;
            self.mark_context_reset(daemon, &live);
            let with_summary = if summary.trim().is_empty() {
                "sem resumo (o agente não o produziu)"
            } else {
                "com um resumo feito pelo agente"
            };
            let message = format!(
                "{state} Nova sessão aberta {with_summary} e o histórico salvo como texto, \
                 limitado ao orçamento; partes antigas podem ter ficado de fora. A conversa \
                 completa continua salva no Flux."
            );
            self.event(daemon, &mut live, "notice", json!({"message": message}));
        }
        let wire = build_handoff(&self.past_turns(daemon, number), &text, HANDOFF_CHAR_BUDGET);
        Ready::Send(if summary.trim().is_empty() {
            wire
        } else {
            format!("[Resumo da sessão anterior]\n{summary}\n[Fim do resumo]\n\n{wire}")
        })
    }

    /// Prompt interno: a resposta não vira parte do turno e permissões são negadas.
    #[allow(clippy::too_many_arguments)]
    async fn silent(
        &self,
        daemon: &Daemon,
        generation: u64,
        provider_id: &str,
        connection: &ConnectionTo<Agent>,
        id: &SessionId,
        text: &str,
        commands: &mut mpsc::Receiver<Command>,
    ) -> Option<Result<(StopReason, String), agent_client_protocol::Error>> {
        self.live().capture = Some(String::new());
        let blocks = vec![ContentBlock::Text(TextContent::new(text))];
        let response = self
            .request(
                daemon,
                generation,
                provider_id,
                connection,
                id,
                blocks,
                commands,
            )
            .await;
        let captured = self.live().capture.take().unwrap_or_default();
        response.map(|r| r.map(|r| (r.stop_reason, captured)))
    }

    /// Falha ou cota num turno: troca para a reserva aprovada em `[acp.reserve]`. O pedido só é
    /// reenviado sozinho quando o agente não chegou a responder nem usar ferramentas.
    pub(super) fn fail_over(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        error: &agent_client_protocol::Error,
    ) {
        if daemon.agents.child(&self.id).is_some() {
            return;
        }
        let Some(reserve) = daemon
            .config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .acp
            .reserve
            .clone()
        else {
            return;
        };
        let target = providers(daemon)
            .into_iter()
            .find(|p| p.id == reserve.provider && p.available);
        let catalog = daemon.agents.catalog_snapshot(daemon);
        let mut live = self.live();
        // Turno novo já em curso, ou o usuário cancelou.
        if live.turn.is_some() || live.last_prompt.is_none() {
            return;
        }
        let last = daemon.db().query_row(
            "SELECT t.id, t.turn_number, t.assistant_text = '' AND NOT EXISTS
                    (SELECT 1 FROM agent_events e WHERE e.turn_id = t.id AND e.kind IN ('tool_call', 'tool_call_update', 'permission_requested')),
                    a.provider_id
             FROM agent_turns t JOIN agent_threads a ON a.id = t.thread_id
             WHERE t.thread_id = ?1 ORDER BY t.turn_number DESC LIMIT 1",
            [&self.id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, u32>(1)?,
                    row.get::<_, bool>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        );
        let Ok((turn_id, number, untouched, current)) = last else {
            return;
        };
        let cause = if is_quota(error) {
            "Cota esgotada"
        } else {
            "Falha"
        };
        let current_model = live
            .config_options
            .iter()
            .find(|o| o.id == "model")
            .map(|o| o.current.clone());
        let same = current == reserve.provider
            && (reserve.model.is_none() || reserve.model == current_model);
        let unknown_model = reserve.model.as_ref().is_some_and(|model| {
            catalog
                .get(&reserve.provider)
                .and_then(|options| options.iter().find(|o| o.id == "model"))
                .is_some_and(|o| !o.options.iter().any(|c| c.value == *model))
        });
        let name = match &reserve.model {
            Some(model) => format!("{}/{model}", reserve.provider),
            None => reserve.provider.clone(),
        };
        let refused = if same {
            Some(format!(
                "{cause} também no modelo reserva ({name}). Nenhuma outra troca foi feita."
            ))
        } else if target.is_none() {
            Some(format!(
                "{cause}: o provedor reserva {name} não está disponível. Nada foi trocado."
            ))
        } else if unknown_model {
            Some(format!(
                "{cause}: o modelo reserva {name} não é oferecido. Nada foi trocado."
            ))
        } else {
            None
        };
        if let Some(message) = refused {
            self.late_notice(daemon, &turn_id, number, message);
            return;
        }
        let initial = reserve.model.clone().map(|m| ("model".to_owned(), m));
        if let Err(error) = self.switch(daemon, &mut live, &reserve.provider, initial) {
            let message = format!("{cause}: não foi possível abrir a reserva {name}: {error:#}");
            self.late_notice(daemon, &turn_id, number, message);
            return;
        }
        live.handoff_pending = true;
        live.expected_model = reserve.model.clone();
        let retry = live.last_prompt.take().filter(|_| untouched);
        let next = if retry.is_some() {
            "O pedido foi reenviado."
        } else {
            "O agente já havia começado a trabalhar: confira o resultado e envie de novo se quiser."
        };
        self.late_notice(
            daemon,
            &turn_id,
            number,
            format!(
                "{cause} em {current}. Conversa trocada para a reserva aprovada: {name}. A nova \
                 sessão recebe o histórico como texto, limitado ao orçamento; o estado interno do \
                 agente anterior não é transferido. {next}"
            ),
        );
        if let Some(prompt) = retry {
            live.queued_prompts.push_front(prompt);
            drop(live);
            self.drain_queue(daemon);
        }
    }

    /// Aviso ligado a um turno já encerrado.
    fn late_notice(&self, daemon: &Daemon, turn_id: &str, number: u32, message: String) {
        let data = json!({"message": message});
        let saved = daemon.db().execute(
            "INSERT INTO agent_events (thread_id, turn_id, kind, payload, created_at)
             VALUES (?1, ?2, 'notice', ?3, ?4)",
            params![self.id, turn_id, data.to_string(), now()],
        );
        if let Err(error) = saved {
            eprintln!("aviso do agente: {error:#}");
        }
        let _ = self.events.send(json!({
            "thread_id": self.id,
            "workspace_id": self.workspace_id,
            "turn": number,
            "kind": "notice",
            "data": data,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigger_respects_smaller_windows_and_the_ceiling() {
        assert!(!needs_room(169_999, 200_000));
        assert!(needs_room(170_000, 200_000));
        assert!(needs_room(340_000, 1_000_000));
        assert!(!needs_room(339_999, 0));
    }
}
