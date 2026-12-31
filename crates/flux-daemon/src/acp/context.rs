//! Controle de contexto antes do turno e troca para o modelo reserva aprovado.
//! Regras em `specs/02-api-and-protocols.md` ("Contexto e modelo reserva").

use super::*;
use crate::config::Reserve;
use flux_protocol::{tr, trf};

/// Teto dos subagentes; janelas menores informadas pelo provedor prevalecem.
/// Conversas do usuário não têm teto: quem decide a compactação é ele, no agente.
pub(super) const SUBAGENT_CEILING: u64 = 400_000;
/// Janela suposta para dividir um texto enorme quando o provedor não informa a dele.
const UNKNOWN_WINDOW: u64 = 400_000;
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

const RESERVE_PREF: &str = "acp_reserve";

/// Reserva aprovada e sua origem. A escolha na interface, inclusive "Nenhum", prevalece.
fn reserve(daemon: &Daemon) -> (Option<Reserve>, Option<&'static str>) {
    if let Some(saved) = load_pref(&daemon.db(), RESERVE_PREF) {
        return (serde_json::from_str(&saved).unwrap_or(None), Some("app"));
    }
    let config = daemon.config.read().unwrap_or_else(|e| e.into_inner());
    let reserve = config.acp.reserve.clone();
    let source = reserve.is_some().then_some("config");
    (reserve, source)
}

impl Hub {
    pub(crate) fn reserve_get(&self, daemon: &Daemon) -> Value {
        let (reserve, source) = reserve(daemon);
        json!({
            "provider": reserve.as_ref().map(|r| &r.provider),
            "model": reserve.as_ref().and_then(|r| r.model.as_ref()),
            "source": source,
        })
    }

    /// Quem chama garante que o pedido veio do canal privado da interface.
    pub(crate) fn reserve_set(&self, daemon: &Daemon, params: &Value) -> Result<Value> {
        let text = |key: &str| {
            params[key]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let reserve = match text("provider") {
            Some(provider) => {
                ensure!(
                    providers(daemon)
                        .iter()
                        .any(|p| p.id == provider && p.available),
                    trf!(
                        "provedor reserva indisponível: {provider}",
                        "reserve provider unavailable: {provider}"
                    )
                );
                let model = text("model");
                if let Some(model) = &model {
                    let offered = self
                        .catalog_snapshot(daemon)
                        .get(&provider)
                        .is_some_and(|c| {
                            c.iter().any(|o| {
                                o.id == "model" && o.options.iter().any(|m| m.value == *model)
                            })
                        });
                    ensure!(
                        offered,
                        trf!(
                            "modelo não oferecido por {provider}: {model}",
                            "model not offered by {provider}: {model}"
                        )
                    );
                }
                Some(Reserve { provider, model })
            }
            None => None,
        };
        save_pref(
            &daemon.db(),
            RESERVE_PREF,
            &serde_json::to_string(&reserve)?,
        );
        Ok(self.reserve_get(daemon))
    }
}

pub(super) fn limit(size: u64) -> u64 {
    if size == 0 {
        SUBAGENT_CEILING
    } else {
        size.min(SUBAGENT_CEILING)
    }
}

/// Modelo reserva aprovado para o mesmo provedor (subagente mantém o provedor fixo).
pub(super) fn reserve_model_for_provider(daemon: &Daemon, provider_id: &str) -> Option<String> {
    let (reserve, _) = reserve(daemon);
    let reserve = reserve?;
    if reserve.provider != provider_id {
        return None;
    }
    reserve.model
}

/// Divide um texto maior que a janela em partes sequenciais abaixo do orçamento.
/// Devolve um único item quando cabe; nunca perde caracteres.
pub(super) fn split_for_window(text: &str, size: u64) -> Vec<String> {
    let window = if size == 0 { UNKNOWN_WINDOW } else { size };
    let window_chars = window.saturating_mul(CHARS_PER_TOKEN) as usize;
    // Limite da janela: só divide quando o próprio texto não cabe.
    if window_chars == 0 || text.chars().count() <= window_chars {
        return vec![text.to_owned()];
    }
    let target = (window_chars * 80 / 100).max(1);
    let chars: Vec<char> = text.chars().collect();
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < chars.len() {
        let mut end = (start + target).min(chars.len());
        if end < chars.len() {
            let lower = start + target / 2;
            if let Some(cut) = (lower..end)
                .rev()
                .find(|&i| chars[i] == '\n' || chars[i].is_whitespace())
            {
                end = cut + 1;
            }
        }
        chunks.push(chars[start..end].iter().collect());
        start = end;
    }
    chunks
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

    /// Conversas cujo conteúdo está na sessão ACP desta (retomadas de delegação a dividem).
    fn session_threads(&self, daemon: &Daemon) -> Vec<String> {
        (|| -> rusqlite::Result<Vec<String>> {
            let db = daemon.db();
            let mut query = db.prepare(
                "SELECT id FROM agent_threads WHERE id = ?1 OR acp_session_id =
                     (SELECT acp_session_id FROM agent_threads WHERE id = ?1)",
            )?;
            let rows = query.query_map([&self.id], |row| row.get(0))?;
            rows.collect()
        })()
        .unwrap_or_else(|_| vec![self.id.clone()])
    }

    fn estimate(&self, daemon: &Daemon, threads: &[String], number: u32, pending: &str) -> u64 {
        let db = daemon.db();
        let chars: u64 = threads
            .iter()
            .map(|thread| {
                // O turno em curso é o `pending`; nas outras conversas contam todos.
                let before = if *thread == self.id { number } else { u32::MAX };
                db.query_row(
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
                    params![thread, before],
                    |row| row.get::<_, i64>(0),
                )
                .ok()
                .and_then(|n| u64::try_from(n).ok())
                .unwrap_or_default()
            })
            .sum();
        (chars + pending.len() as u64) / CHARS_PER_TOKEN
    }

    /// Turnos anteriores ao `number` desta conversa, para reenvio como texto.
    pub(super) fn past_turns(&self, daemon: &Daemon, number: u32) -> Vec<(u32, String, String)> {
        let threads = self.session_threads(daemon);
        let db = daemon.db();
        let mut past = Vec::new();
        for thread in &threads {
            let before = if *thread == self.id { number } else { u32::MAX };
            let rows = (|| -> rusqlite::Result<Vec<(i64, u32, String, String)>> {
                let mut query = db.prepare(
                    "SELECT started_at, turn_number, user_prompt, assistant_text FROM agent_turns
                     WHERE thread_id = ?1 AND turn_number < ?2",
                )?;
                let rows = query.query_map(params![thread, before], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    ))
                })?;
                rows.collect()
            })();
            past.extend(rows.unwrap_or_default());
        }
        past.sort_by_key(|(started, turn, ..)| (*started, *turn));
        past.into_iter()
            .zip(1..)
            .map(|((_, _, prompt, answer), n)| (n, prompt, answer))
            .collect()
    }

    fn notice(&self, daemon: &Daemon, message: String) {
        let mut live = self.live();
        self.event(daemon, &mut live, "notice", json!({"message": message}));
    }

    /// Só em subagentes. Perto do limite: compacta pelo comando nativo anunciado; sem ele (ou se não bastar),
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
            if !live.subagent {
                return Ready::Send(text);
            }
            let Some(number) = live.turn.as_ref().map(|t| t.number) else {
                return Ready::Send(text);
            };
            let native = live
                .available_commands
                .iter()
                .any(|c| c.name == COMPACT && c.source == "agent");
            (number, live.context_used, live.context_size, native)
        };
        // Primeiro turno de uma sessão própria não tem o que compactar.
        let threads = self.session_threads(daemon);
        if number <= 1 && threads.len() == 1 {
            return Ready::Send(text);
        }
        let estimated = used == 0;
        let used = if estimated {
            self.estimate(daemon, &threads, number, &text)
        } else {
            used + text.len() as u64 / CHARS_PER_TOKEN
        };
        if !needs_room(used, size) {
            return Ready::Send(text);
        }
        let measured = if estimated {
            tr!(
                "estimado (o provedor não informou o uso; não há garantia de teto)",
                "estimated (the provider did not report usage; no cap is guaranteed)"
            )
        } else {
            "informado pelo provedor"
        };
        let state = trf!(
            "Contexto perto do limite: cerca de {used} de {} tokens, {measured}.",
            "Context near the limit: about {used} of {} tokens, {measured}.",
            limit(size)
        );

        if native {
            self.notice(
                daemon,
                trf!(
                    "{state} Pedindo a compactação nativa do provedor.",
                    "{state} Asking for the provider's native compaction."
                ),
            );
            {
                let mut live = self.live();
                live.context_used = 0;
                live.delivered.clear();
            }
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
                tr!(
                    "A compactação nativa não liberou espaço suficiente.",
                    "Native compaction did not free enough space."
                )
                .into(),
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
        let past = self.past_turns(daemon, number);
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
                tr!(
                    "sem resumo (o agente não o produziu)",
                    "without a summary (the agent did not produce one)"
                )
            } else {
                tr!(
                    "com um resumo feito pelo agente",
                    "with a summary made by the agent"
                )
            };
            let message = trf!(
                "{state} Nova sessão aberta {with_summary} e o histórico salvo como texto, \
                 limitado ao orçamento; partes antigas podem ter ficado de fora. A conversa \
                 completa continua salva no Flux.",
                "{state} New session opened {with_summary} and the saved history as text, limited to the budget; older parts may have been left out. The full chat is still saved in Flux."
            );
            self.event(daemon, &mut live, "notice", json!({"message": message}));
        }
        let wire = build_handoff(&past, &text, HANDOFF_CHAR_BUDGET);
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

    /// Sessão retomada sem uso informado: parte do último registrado pela tarefa anterior.
    pub(super) fn previous_usage(&self, daemon: &Daemon) -> Option<(u64, u64)> {
        let threads = self.session_threads(daemon);
        daemon
            .agents
            .subagents
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|e| e.info.child_thread_id != self.id)
            .filter(|e| threads.contains(&e.info.child_thread_id))
            .filter(|e| e.info.context_used.is_some())
            .max_by_key(|e| (e.info.started_at, e.info.finished_at))
            .and_then(|e| e.info.context_used.zip(e.info.context_size))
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
        let Some(reserve) = reserve(daemon).0 else {
            return;
        };
        let target = providers(daemon)
            .into_iter()
            .find(|p| p.id == reserve.provider && p.available);
        let catalog = daemon.agents.catalog_snapshot(daemon);
        let mut live = self.live();
        if super::bot_delegation::ensure_available(&daemon.db(), &self.id).is_err() {
            return;
        }
        // Turno novo já em curso, ou o usuário cancelou.
        if live.turn.is_some() || live.last_prompt.is_none() {
            return;
        }
        let last = daemon.db().query_row(
            "SELECT t.id, t.turn_number, t.assistant_text = '' AND NOT EXISTS
                    (SELECT 1 FROM agent_events e WHERE e.turn_id = t.id AND e.kind IN ('tool_call', 'tool_call_update', 'permission_requested', 'steer')),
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
            Some(trf!(
                "{cause} também no modelo reserva ({name}). Nenhuma outra troca foi feita.",
                "{cause} on the reserve model ({name}) too. No other switch was made."
            ))
        } else if target.is_none() {
            Some(trf!(
                "{cause}: o provedor reserva {name} não está disponível. Nada foi trocado.",
                "{cause}: reserve provider {name} is not available. Nothing was switched."
            ))
        } else if unknown_model {
            Some(trf!(
                "{cause}: o modelo reserva {name} não é oferecido. Nada foi trocado.",
                "{cause}: reserve model {name} is not offered. Nothing was switched."
            ))
        } else {
            None
        };
        if let Some(message) = refused {
            self.late_notice(daemon, &turn_id, number, message);
            return;
        }
        let initial = reserve.model.clone().map(|m| ("model".to_owned(), m));
        if let Err(error) = self.switch(
            daemon,
            &mut live,
            &reserve.provider,
            initial,
            reserve.model.as_deref(),
        ) {
            let message = trf!(
                "{cause}: não foi possível abrir a reserva {name}: {error:#}",
                "{cause}: could not open the reserve {name}: {error:#}"
            );
            self.late_notice(daemon, &turn_id, number, message);
            return;
        }
        live.handoff_pending = true;
        let retry = live.last_prompt.take().filter(|_| untouched);
        let next = if retry.is_some() {
            tr!("O pedido foi reenviado.", "The request was resent.")
        } else {
            tr!(
                "O agente já havia começado a trabalhar: confira o resultado e envie de novo se quiser.",
                "The agent had already started working: check the result and send again if you want."
            )
        };
        self.late_notice(
            daemon,
            &turn_id,
            number,
            trf!("{cause} em {current}. Conversa trocada para a reserva aprovada: {name}. A nova \
                 sessão recebe o histórico como texto, limitado ao orçamento; o estado interno do \
                 agente anterior não é transferido. {next}", "{cause} on {current}. Chat switched to the approved reserve: {name}. The new session receives the history as text, limited to the budget; the previous agent's internal state is not transferred. {next}"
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
        self.late_event(
            daemon,
            turn_id,
            number,
            "notice",
            json!({"message": message}),
        );
    }

    pub(super) fn late_event(
        &self,
        daemon: &Daemon,
        turn_id: &str,
        number: u32,
        kind: &str,
        data: Value,
    ) {
        let saved = daemon.db().execute(
            "INSERT INTO agent_events (thread_id, turn_id, kind, payload, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![self.id, turn_id, kind, data.to_string(), now()],
        );
        if let Err(error) = saved {
            eprintln!("evento do agente: {error:#}");
        }
        let _ = self.events.send(json!({
            "thread_id": self.id,
            "workspace_id": self.workspace_id,
            "turn": number,
            "kind": kind,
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

    #[test]
    fn oversized_prompt_is_split_without_losing_content() {
        let small = "ok";
        assert_eq!(split_for_window(small, 0), vec!["ok"]);
        let text = format!("{}\n{}", "a".repeat(1_300_000), "b".repeat(500_000));
        let parts = split_for_window(&text, 0);
        assert!(parts.len() >= 2, "{} partes", parts.len());
        assert_eq!(parts.concat(), text);
        assert!(parts.iter().all(|p| p.chars().count() <= 1_600_000));
    }
}
