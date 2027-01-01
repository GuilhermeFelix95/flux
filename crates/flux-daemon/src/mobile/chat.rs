use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::server::Daemon;
use std::sync::Arc;

const MAX_CHATS: usize = 100;
const MAX_PROMPT_BYTES: usize = 8192;

#[derive(Deserialize)]
#[serde(tag = "op", deny_unknown_fields)]
pub(super) enum Request {
    #[serde(rename = "pair")]
    Pair { ticket: String },
    #[serde(rename = "device.status")]
    Status,
    #[serde(rename = "project.list")]
    Projects,
    #[serde(rename = "chat.list")]
    List { project_id: String },
    #[serde(rename = "chat.create")]
    Create { project_id: String },
    #[serde(rename = "chat.prompt")]
    Prompt { thread_id: String, text: String },
    #[serde(rename = "chat.turn")]
    Turn { thread_id: String, turn_id: String },
}

pub(super) struct Chat {
    thread: String,
    project: String,
    title: String,
    turn: Option<String>,
}

pub(super) fn call(daemon: &Arc<Daemon>, chats: &mut Vec<Chat>, request: Request) -> Result<Value> {
    match request {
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
        Request::List { project_id } => Ok(json!(
            chats
                .iter()
                .rev()
                .filter(|chat| chat.project == project_id)
                .map(|chat| json!({"thread_id": chat.thread, "title": chat.title}))
                .collect::<Vec<_>>()
        )),
        Request::Create { project_id } => {
            ensure!(chats.len() < MAX_CHATS, "chat_limit");
            let thread = daemon
                .agents
                .create_remote_thread(daemon, &project_id)
                .map_err(|_| anyhow::anyhow!("create_failed"))?;
            let response = json!({"thread_id": thread, "title": ""});
            chats.push(Chat {
                thread,
                project: project_id,
                title: String::new(),
                turn: None,
            });
            Ok(response)
        }
        Request::Prompt { thread_id, text } => {
            let chat = chats
                .iter_mut()
                .find(|chat| chat.thread == thread_id)
                .context("inactive_chat")?;
            let text = text.trim();
            ensure!(
                !text.is_empty() && text.len() <= MAX_PROMPT_BYTES,
                "invalid_prompt"
            );
            let turn = daemon
                .agents
                .start_remote_turn(daemon, &thread_id, text.to_owned())
                .map_err(|_| anyhow::anyhow!("prompt_failed"))?;
            if chat.title.is_empty() {
                chat.title = text
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(72)
                    .collect();
            }
            let response = json!({"turn_id": turn, "title": chat.title});
            chat.turn = Some(turn);
            Ok(response)
        }
        Request::Turn { thread_id, turn_id } => {
            ensure!(
                chats
                    .iter()
                    .any(|chat| chat.thread == thread_id && chat.turn.as_deref() == Some(&turn_id)),
                "inactive_chat"
            );
            daemon
                .agents
                .remote_turn(daemon, &thread_id, &turn_id)
                .map_err(|_| anyhow::anyhow!("turn_failed"))
        }
        Request::Pair { .. } | Request::Status => unreachable!(),
    }
}

use anyhow::Context;
