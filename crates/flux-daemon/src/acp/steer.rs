//! Mensagem enviada durante o turno: vai direto ao agente (`_session/steering`), que
//! decide quando tratá-la. Sem suporte, ou se ele recusar, segue na fila.

use super::*;
use agent_client_protocol::UntypedMessage;

const STEER_METHOD: &str = "_session/steering";
pub(super) const SENDING: &str = "sending";

/// O agente anuncia o suporte em `InitializeResponse._meta.steering.supported`.
pub(super) fn supported(meta: Option<&serde_json::Map<String, Value>>) -> bool {
    meta.is_some_and(|m| m.get("steering").is_some_and(|s| s["supported"] == true))
}

/// Envia sem esperar a resposta: o turno segue sendo atendido.
pub(super) fn deliver(
    connection: &ConnectionTo<Agent>,
    id: &SessionId,
    blocks: Vec<ContentBlock>,
    reply: oneshot::Sender<bool>,
) {
    let params = json!({
        "sessionId": id,
        "prompt": blocks,
        // Sem turno em andamento o agente devolve a mensagem em vez de abrir um por conta.
        "_meta": {"steering": {"idleBehavior": "promptRequired"}},
    });
    let Ok(message) = UntypedMessage::new(STEER_METHOD, params) else {
        return;
    };
    let sent = connection.send_request(message).block_task();
    tokio::spawn(async move {
        let injected = sent.await.is_ok_and(|r| r["outcome"] == "injected");
        let _ = reply.send(injected);
    });
}

impl Session {
    /// Entrega a mensagem ao turno em curso. `false`: fica para a fila.
    pub(super) fn steer(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        live: &mut Live,
        item: &QueuedPrompt,
    ) -> bool {
        // Comandos e menções de modelo precisam de um turno próprio; e nada fura a fila.
        let known_providers: Vec<String> = providers(daemon).into_iter().map(|p| p.id).collect();
        if !live.steering
            || live.turn.is_none()
            || live.capture.is_some()
            || live.queued_prompts.iter().any(|q| q.status != SENDING)
            || item.text.trim_start().starts_with(['/', '@'])
            || !extract_model_mentions(&item.text, &known_providers).is_empty()
        {
            return false;
        }
        let Some(commands) = live.commands.clone() else {
            return false;
        };
        let blocks = prompt_blocks(
            self.steer_text(daemon, item),
            &item.attachments,
            live.supports_image,
        );
        let (reply, outcome) = oneshot::channel();
        if commands.try_send(Command::Steer { blocks, reply }).is_err() {
            return false;
        }
        let session = Arc::clone(self);
        let daemon = Arc::clone(daemon);
        let queue_id = item.id.clone();
        tokio::spawn(async move {
            let injected = outcome.await.unwrap_or(false);
            session.steered(&daemon, &queue_id, injected);
        });
        true
    }

    fn steer_text(&self, daemon: &Daemon, item: &QueuedPrompt) -> String {
        let mut text = flux_protocol::expand_project_mentions_with(
            &flux_protocol::expand_plugin_mentions(&item.text),
            |pid| {
                daemon
                    .db()
                    .query_row(
                        "SELECT name, root_path FROM projects WHERE id = ?1",
                        [pid],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .ok()
            },
        );
        if asks_flux_browser(&item.text) {
            text = expand_flux_browser(
                &text,
                flux_protocol::browser_mention(&item.text).flatten(),
                &resolve_flux_binary(),
                &daemon.browser_status(),
                {
                    let db = daemon.db();
                    db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM agent_bots WHERE thread_id = ?1)",
                        [&item.thread_id],
                        |row| row.get::<_, bool>(0),
                    )
                    .unwrap_or(true)
                        && !browser_access(&db, &item.thread_id)
                },
            );
        }
        if !item.attachments.is_empty() {
            let block = format_attachments_block(&item.attachments);
            text = format!("{text}\n\n{block}");
        }
        text
    }

    /// Resposta do agente: recebida, a mensagem sai da fila e entra no turno.
    fn steered(self: &Arc<Self>, daemon: &Arc<Daemon>, queue_id: &str, injected: bool) {
        let mut live = self.live();
        let Some(at) = live.queued_prompts.iter().position(|q| q.id == queue_id) else {
            return;
        };
        if injected {
            let Some(item) = live.queued_prompts.remove(at) else {
                return;
            };
            let data = json!({"text": item.text, "attachments": item.attachments});
            if live.turn.is_some() {
                self.event(daemon, &mut live, "steer", data);
            } else {
                self.late_steer(daemon, data);
            }
        } else {
            live.queued_prompts[at].status = "awaiting_turn".into();
        }
        let items: Vec<&QueuedPrompt> = live.queued_prompts.iter().collect();
        self.send(&live, "queue_updated", json!({ "items": items }));
        drop(live);
        // O turno pode ter acabado enquanto a resposta não vinha.
        self.drain_queue(daemon);
    }

    /// O turno encerrou antes da confirmação: registra no último.
    fn late_steer(&self, daemon: &Daemon, data: Value) {
        let last = daemon.db().query_row(
            "SELECT id, turn_number FROM agent_turns WHERE thread_id = ?1
             ORDER BY turn_number DESC LIMIT 1",
            [&self.id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, u32>(1)?)),
        );
        if let Ok((turn_id, number)) = last {
            self.late_event(daemon, &turn_id, number, "steer", data);
        }
    }
}
