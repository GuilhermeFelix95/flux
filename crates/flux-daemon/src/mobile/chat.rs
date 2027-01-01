use anyhow::{Context, Result, ensure};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

use crate::{
    acp::remote_chat::{MobileDecision, MobileQuestionAnswer, history},
    config::PermissionMode,
    server::Daemon,
};

use super::uploads::Uploads;

const MAX_CHATS: u32 = 100;
const MAX_PROMPT_BYTES: usize = 8192;
const PAGE_SIZE: u32 = 40;

// A device may open regular project conversations and the ones it created itself.
// Keep the provenance check even after a pairing (and its mobile_chats row) is revoked.
const MOBILE_THREADS: &str = "
    FROM agent_threads t
    JOIN workspaces w ON w.id = t.workspace_id
    JOIN blocks b ON b.id = t.block_id
    WHERE w.is_archived = 0 AND b.kind = 'chat_acp'
    AND (t.mobile_created = 0 OR EXISTS (
        SELECT 1 FROM mobile_chats c WHERE c.thread_id = t.id AND c.device_id = ?1
    ))
    AND NOT EXISTS (SELECT 1 FROM agent_bots WHERE thread_id = t.id)
    AND NOT EXISTS (SELECT 1 FROM subagents WHERE child_thread_id = t.id)
    AND NOT EXISTS (
        SELECT 1 FROM plugin_kv WHERE plugin_id = 'flux:prefs' AND key = 'global_assistant_thread'
        AND json_extract(value_json, '$') = t.id
    )
    AND NOT EXISTS (
        SELECT 1 FROM json_each(COALESCE((
            SELECT value_json FROM plugin_kv WHERE plugin_id = 'flux:followups' AND key = 'tasks'
        ), '[]')) WHERE json_extract(value, '$.thread_id') = t.id
    )";
const TITLE: &str = "substr(CASE WHEN b.title != t.provider_id OR EXISTS (
    SELECT 1 FROM agent_turns WHERE thread_id = t.id
) THEN b.title ELSE '' END, 1, 256)";

#[derive(Deserialize)]
#[serde(tag = "op", deny_unknown_fields)]
pub(super) enum Request {
    #[serde(rename = "pair")]
    Pair { ticket: String },
    #[serde(rename = "device.status")]
    Status,
    #[serde(rename = "chat.image")]
    Image {
        thread_id: String,
        turn_id: String,
        image_id: String,
        offset: usize,
    },
    #[serde(rename = "project.list")]
    Projects,
    #[serde(rename = "chat.list")]
    List {
        project_id: String,
        #[serde(default)]
        offset: u32,
    },
    #[serde(rename = "chat.create")]
    Create { project_id: String },
    #[serde(rename = "chat.prompt")]
    Prompt {
        thread_id: String,
        text: String,
        #[serde(default)]
        attachment_ids: Vec<String>,
    },
    #[serde(rename = "chat.history")]
    History {
        thread_id: String,
        revision: String,
        cursor: Option<history::Cursor>,
        after: Option<i64>,
    },
    #[serde(rename = "chat.attachment.begin")]
    BeginAttachment {
        thread_id: String,
        name: String,
        size_bytes: u64,
    },
    #[serde(rename = "chat.attachment.append")]
    AppendAttachment {
        thread_id: String,
        upload_id: String,
        offset: u64,
        data: String,
    },
    #[serde(rename = "chat.attachment.discard")]
    DiscardAttachment {
        thread_id: String,
        upload_id: String,
    },
    #[serde(rename = "chat.question")]
    Question {
        thread_id: String,
        question_id: String,
        #[serde(default)]
        offset: usize,
    },
    #[serde(rename = "chat.question.answer")]
    AnswerQuestion {
        thread_id: String,
        question_id: String,
        cancelled: bool,
        answers: Vec<MobileQuestionAnswer>,
    },
    #[serde(rename = "chat.turn")]
    Turn { thread_id: String, turn_id: String },
    #[serde(rename = "chat.state")]
    State { thread_id: String },
    #[serde(rename = "chat.providers")]
    Providers { thread_id: String },
    #[serde(rename = "chat.options.load")]
    LoadOptions { thread_id: String },
    #[serde(rename = "chat.provider.set")]
    SetProvider {
        thread_id: String,
        provider_id: String,
    },
    #[serde(rename = "chat.config.set")]
    SetConfig {
        thread_id: String,
        provider_id: String,
        config_id: String,
        value: String,
    },
    #[serde(rename = "chat.permission.decide")]
    Decide {
        thread_id: String,
        permission_id: String,
        decision: MobileDecision,
    },
    #[serde(rename = "chat.permission.mode.set")]
    SetMode {
        thread_id: String,
        mode: PermissionMode,
    },
    #[serde(rename = "chat.permission.ask")]
    Ask { thread_id: String },
}

fn chat_title(daemon: &Daemon, device: &str, thread: &str) -> Result<String> {
    daemon
        .db()
        .query_row(
            &format!("SELECT {TITLE} {MOBILE_THREADS} AND t.id = ?2"),
            params![device, thread],
            |row| row.get(0),
        )
        .optional()?
        .context("inactive_chat")
}

pub(super) fn call(
    daemon: &Arc<Daemon>,
    uploads: &mut Uploads,
    media: &mut super::media::Cache,
    device: &str,
    request: Request,
) -> Result<Value> {
    match request {
        Request::Image {
            thread_id,
            turn_id,
            image_id,
            offset,
        } => {
            chat_title(daemon, device, &thread_id)?;
            media
                .read(&daemon.db(), &thread_id, &turn_id, &image_id, offset)
                .map_err(|error| {
                    if error.to_string() == "invalid_cursor" {
                        error
                    } else {
                        anyhow::anyhow!("invalid_image")
                    }
                })
        }
        Request::Projects => {
            let projects = daemon.workspace_call("project.list", json!({}))?;
            let projects = projects.as_array().context("Invalid project list")?;
            Ok(json!(
                projects
                    .iter()
                    .map(|p| json!({"id": p["id"], "name": p["name"]}))
                    .collect::<Vec<_>>()
            ))
        }
        Request::List { project_id, offset } => {
            let db = daemon.db();
            let mut chats = db.prepare(&format!(
                "SELECT t.id, {TITLE}, t.state, CASE WHEN w.is_worktree THEN substr(w.name, 1, 128) END
                 {MOBILE_THREADS} AND w.project_id = ?2
                 ORDER BY t.created_at DESC, t.id DESC LIMIT ?3 OFFSET ?4",
            ))?;
            Ok(json!(
                chats
                    .query_map(params![device, project_id, PAGE_SIZE, offset], |row| {
                        Ok(json!({
                            "thread_id": row.get::<_, String>(0)?,
                            "title": row.get::<_, String>(1)?,
                            "state": row.get::<_, String>(2)?,
                            "workspace": row.get::<_, Option<String>>(3)?,
                        }))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            ))
        }
        Request::Create { project_id } => {
            let count: u32 = daemon.db().query_row(
                "SELECT count(*) FROM mobile_chats WHERE device_id = ?1",
                [device],
                |row| row.get(0),
            )?;
            ensure!(count < MAX_CHATS, "chat_limit");
            let thread = daemon
                .agents
                .create_remote_thread_for(daemon, &project_id, Some(device))
                .map_err(|_| anyhow::anyhow!("create_failed"))?;
            Ok(json!({"thread_id": thread, "title": ""}))
        }
        Request::Prompt {
            thread_id,
            text,
            attachment_ids,
        } => {
            let title = chat_title(daemon, device, &thread_id)?;
            let text = text.trim();
            ensure!(
                (!text.is_empty() || !attachment_ids.is_empty()) && text.len() <= MAX_PROMPT_BYTES,
                "invalid_prompt"
            );
            let files = uploads.materialize(daemon, device, &thread_id, &attachment_ids)?;
            let turn = daemon.agents.mobile_prompt(
                daemon,
                &thread_id,
                text.to_owned(),
                files
                    .iter()
                    .map(|(attachment, _)| attachment.clone())
                    .collect(),
            );
            for (attachment, mut file) in files {
                // A command can fail to reach the provider after ACP has recorded the turn.
                let recorded = || {
                    daemon.db().query_row(
                    "SELECT EXISTS(SELECT 1 FROM agent_events e, json_each(e.payload, '$.attachments') a
                     WHERE e.thread_id = ?1 AND e.kind = 'attachments'
                     AND json_extract(a.value, '$.id') = ?2)",
                    params![thread_id, attachment.id],
                    |row| row.get::<_, bool>(0),
                ).unwrap_or(true)
                };
                if turn.is_ok() || recorded() {
                    file.disable_cleanup(true);
                }
            }
            let turn = turn.map_err(|_| anyhow::anyhow!("prompt_failed"))?;
            let title = chat_title(daemon, device, &thread_id).unwrap_or(title);
            Ok(json!({"turn_id": turn, "title": title}))
        }
        Request::History {
            thread_id,
            revision,
            cursor,
            after,
        } => {
            chat_title(daemon, device, &thread_id)?;
            daemon
                .agents
                .mobile_history(daemon, &thread_id, &revision, cursor, after)
        }
        Request::BeginAttachment {
            thread_id,
            name,
            size_bytes,
        } => {
            chat_title(daemon, device, &thread_id)?;
            let id = uploads.begin(daemon, device, &thread_id, name, size_bytes)?;
            Ok(json!({"upload_id": id}))
        }
        Request::AppendAttachment {
            thread_id,
            upload_id,
            offset,
            data,
        } => {
            chat_title(daemon, device, &thread_id)?;
            let offset = uploads.append(device, &thread_id, &upload_id, offset, &data)?;
            Ok(json!({"offset": offset}))
        }
        Request::DiscardAttachment {
            thread_id,
            upload_id,
        } => {
            chat_title(daemon, device, &thread_id)?;
            uploads.discard(device, &thread_id, &upload_id);
            Ok(json!({}))
        }
        Request::Question {
            thread_id,
            question_id,
            offset,
        } => {
            chat_title(daemon, device, &thread_id)?;
            let question = daemon.agents.mobile_question(&thread_id, &question_id)?;
            history::chunk(&serde_json::to_vec(&question)?, offset)
        }
        Request::AnswerQuestion {
            thread_id,
            question_id,
            cancelled,
            answers,
        } => {
            chat_title(daemon, device, &thread_id)?;
            daemon
                .agents
                .mobile_answer_question(daemon, &thread_id, &question_id, cancelled, answers)
                .map_err(|_| anyhow::anyhow!("question_failed"))?;
            Ok(json!({}))
        }
        Request::Turn { thread_id, turn_id } => {
            chat_title(daemon, device, &thread_id)?;
            daemon
                .agents
                .remote_turn(daemon, &thread_id, &turn_id)
                .map_err(|_| anyhow::anyhow!("turn_failed"))
        }
        Request::State { thread_id } => {
            let title = chat_title(daemon, device, &thread_id)?;
            Ok(serde_json::to_value(
                daemon.agents.mobile_state(daemon, &thread_id, title)?,
            )?)
        }
        Request::Providers { thread_id } => {
            chat_title(daemon, device, &thread_id)?;
            Ok(daemon.agents.mobile_providers(daemon))
        }
        Request::LoadOptions { thread_id } => {
            chat_title(daemon, device, &thread_id)?;
            daemon
                .agents
                .mobile_load_options(daemon, &thread_id)
                .map_err(|_| anyhow::anyhow!("config_failed"))?;
            Ok(json!({}))
        }
        Request::SetProvider {
            thread_id,
            provider_id,
        } => {
            chat_title(daemon, device, &thread_id)?;
            daemon
                .agents
                .mobile_set_provider(daemon, &thread_id, provider_id)
                .map_err(|_| anyhow::anyhow!("config_failed"))?;
            Ok(json!({}))
        }
        Request::SetConfig {
            thread_id,
            provider_id,
            config_id,
            value,
        } => {
            chat_title(daemon, device, &thread_id)?;
            daemon
                .agents
                .mobile_set_config(daemon, &thread_id, &provider_id, config_id, value)
                .map_err(|_| anyhow::anyhow!("config_failed"))?;
            Ok(json!({}))
        }
        Request::Decide {
            thread_id,
            permission_id,
            decision,
        } => {
            chat_title(daemon, device, &thread_id)?;
            daemon
                .agents
                .mobile_resolve(daemon, &thread_id, &permission_id, decision)
                .map_err(|_| anyhow::anyhow!("permission_failed"))?;
            Ok(json!({}))
        }
        Request::SetMode { thread_id, mode } => {
            chat_title(daemon, device, &thread_id)?;
            let mode = daemon
                .agents
                .mobile_set_mode(daemon, &thread_id, mode)
                .map_err(|_| anyhow::anyhow!("mode_failed"))?;
            Ok(json!({"mode": mode}))
        }
        Request::Ask { thread_id } => {
            chat_title(daemon, device, &thread_id)?;
            daemon
                .agents
                .mobile_set_mode(daemon, &thread_id, PermissionMode::Ask)?;
            Ok(json!({}))
        }
        Request::Pair { .. } | Request::Status => unreachable!(),
    }
}
