use super::*;

// This is the decoded data budget, before base64 and the outer Wi-Fi envelope.
const PAGE_BYTES: usize = 192 * 1024;
const PAGE_TURNS: u32 = 8;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Cursor {
    turn: i64,
    offset: usize,
}

pub(crate) fn chunk(bytes: &[u8], offset: usize) -> Result<Value> {
    ensure!(offset < bytes.len(), "invalid_cursor");
    let end = bytes.len().min(offset + PAGE_BYTES);
    Ok(json!({
        "data": BASE64.encode(&bytes[offset..end]),
        "next": (end < bytes.len()).then_some(end),
    }))
}

impl Hub {
    pub(crate) fn mobile_history(
        &self,
        daemon: &Daemon,
        thread: &str,
        revision: &str,
        cursor: Option<Cursor>,
        after: Option<i64>,
    ) -> Result<Value> {
        let session = self.session(daemon, thread)?;
        let live = session.live();
        ensure!(
            !live.retired && live.mobile_history_revision == revision,
            "history_changed"
        );
        page(daemon, thread, cursor, after)
    }
}

fn page(
    daemon: &Daemon,
    thread: &str,
    cursor: Option<Cursor>,
    after: Option<i64>,
) -> Result<Value> {
    let Cursor { turn, offset } = cursor.unwrap_or(Cursor {
        turn: i64::MAX,
        offset: 0,
    });
    let after = after.unwrap_or(0);
    ensure!(after >= 0 && turn > after, "invalid_cursor");
    let db = daemon.db();
    let mut turns = db.prepare(
        "SELECT turn_number, id, user_prompt, status, assistant_text, provider_id FROM agent_turns
         WHERE thread_id = ?1 AND turn_number <= ?2 AND turn_number > ?3
         AND status IN ('completed', 'cancelled', 'error')
         ORDER BY turn_number DESC LIMIT ?4",
    )?;
    let mut rows = turns.query(params![thread, turn, after, PAGE_TURNS + 1])?;
    let mut budget = PAGE_BYTES;
    let mut parts = Vec::new();
    let mut next = None;
    while let Some(row) = rows.next()? {
        let number: i64 = row.get(0)?;
        let offset = if parts.is_empty() { offset } else { 0 };
        ensure!(offset == 0 || number == turn, "invalid_cursor");
        if budget == 0 || parts.len() == PAGE_TURNS as usize {
            next = Some(Cursor {
                turn: number,
                offset,
            });
            break;
        }
        let id: String = row.get(1)?;
        let bytes = snapshot(&db, thread, &id, row)?;
        ensure!(offset < bytes.len(), "invalid_cursor");
        if !parts.is_empty() && bytes.len() > budget {
            next = Some(Cursor {
                turn: number,
                offset,
            });
            break;
        }
        let end = bytes.len().min(offset + budget);
        let done = end == bytes.len();
        parts.push(json!({
            "turn": number,
            "data": BASE64.encode(&bytes[offset..end]),
            "done": done,
        }));
        budget -= end - offset;
        if !done {
            next = Some(Cursor {
                turn: number,
                offset: end,
            });
            break;
        }
    }
    ensure!(offset == 0 || !parts.is_empty(), "invalid_cursor");
    Ok(json!({ "parts": parts, "next": next }))
}

fn snapshot(
    db: &rusqlite::Connection,
    thread: &str,
    id: &str,
    row: &rusqlite::Row<'_>,
) -> Result<Vec<u8>> {
    let mut messages = db.prepare(
        "SELECT kind, payload FROM agent_events WHERE thread_id = ?1 AND turn_id = ?2
         AND kind IN ('attachments', 'steer') ORDER BY id",
    )?;
    let mut messages = messages.query(params![thread, id])?;
    let mut forwarded = Vec::new();
    let mut attachments = Vec::new();
    while let Some(row) = messages.next()? {
        let kind: String = row.get(0)?;
        let data: Value = serde_json::from_str(&row.get::<_, String>(1)?)?;
        if kind == "steer" {
            if let Some(text) = data["text"].as_str() {
                forwarded.push(text.to_owned());
            }
        }
        attachments.extend(MobileAttachment::from_saved(&data));
    }
    let mut tool_events = db.prepare(
        "SELECT json_extract(payload, '$.toolCallId'),
                json_extract(payload, '$.kind'), json_extract(payload, '$.status')
         FROM agent_events WHERE thread_id = ?1 AND turn_id = ?2
         AND kind IN ('tool_call', 'tool_call_update') ORDER BY id",
    )?;
    let events = tool_events
        .query_map(params![thread, id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(serde_json::to_vec(&json!({
        "id": id,
        "provider_id": row.get::<_, Option<String>>(5)?,
        "prompt": row.get::<_, String>(2)?,
        "status": row.get::<_, String>(3)?,
        "text": row.get::<_, Option<String>>(4)?.unwrap_or_default(),
        "forwarded": forwarded,
        "attachments": attachments,
        "images": crate::mobile::media::images(db, thread, id)?,
        "tools": mobile_tools(events),
    }))?)
}
