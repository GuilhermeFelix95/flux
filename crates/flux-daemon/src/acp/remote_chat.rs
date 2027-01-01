use super::*;

const MAX_REPLY_CHARS: usize = 32 * 1024;

impl Hub {
    pub(crate) fn create_remote_thread(&self, daemon: &Daemon, project: &str) -> Result<String> {
        let workspace_id = workspace::main_for_project(&daemon.db(), project)?.id;
        let thread = create_thread(
            daemon,
            Create {
                workspace_id,
                provider_id: None,
                mode: Some(PermissionMode::Ask),
            },
            None,
            false,
        )?;
        Ok(thread.id)
    }

    pub(crate) fn start_remote_turn(
        &self,
        daemon: &Arc<Daemon>,
        thread: &str,
        text: String,
    ) -> Result<String> {
        self.session(daemon, thread)?.remote_prompt(daemon, text)
    }

    pub(crate) fn remote_turn(&self, daemon: &Daemon, thread: &str, turn: &str) -> Result<Value> {
        let session = self.session(daemon, thread)?;
        let live = session.live();
        if let Some(active) = live.turn.as_ref().filter(|active| active.id == turn) {
            let status = if !live.pending.is_empty() || self.awaiting_user_response(thread) {
                "waiting_desktop"
            } else {
                "running"
            };
            return Ok(snapshot(status, &active.answer));
        }
        let (status, answer): (String, Option<String>) = daemon.db().query_row(
            "SELECT status, assistant_text FROM agent_turns WHERE thread_id = ?1 AND id = ?2",
            params![thread, turn],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let status = match status.as_str() {
            "completed" => "completed",
            "cancelled" => "cancelled",
            _ => "error",
        };
        Ok(snapshot(status, answer.as_deref().unwrap_or_default()))
    }
}

fn snapshot(status: &str, answer: &str) -> Value {
    let end = answer.char_indices().nth(MAX_REPLY_CHARS).map(|(i, _)| i);
    json!({
        "status": status,
        "text": &answer[..end.unwrap_or(answer.len())],
        "truncated": end.is_some(),
    })
}
