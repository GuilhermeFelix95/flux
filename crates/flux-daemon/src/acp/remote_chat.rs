use super::*;

#[cfg(target_os = "linux")]
pub(crate) mod history;

const MAX_REPLY_CHARS: usize = 32 * 1024;

impl Hub {
    #[cfg(feature = "remote-experimental")]
    pub(crate) fn create_remote_thread(&self, daemon: &Daemon, project: &str) -> Result<String> {
        self.create_remote_thread_for(daemon, project, None)
    }

    pub(crate) fn create_remote_thread_for(
        &self,
        daemon: &Daemon,
        project: &str,
        device: Option<&str>,
    ) -> Result<String> {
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
            device,
        )?;
        Ok(thread.id)
    }

    #[cfg(feature = "remote-experimental")]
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

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MobileDecision {
    ApproveOnce,
    Deny,
    AllowAll,
}

#[derive(Serialize)]
pub(crate) struct MobileState {
    title: String,
    provider_id: String,
    options_status: &'static str,
    config_options: Vec<ConfigOption>,
    config_update: MobileConfigUpdate,
    can_configure: bool,
    mode: &'static str,
    waiting_desktop: bool,
    question_id: Option<String>,
    history_head: Option<i64>,
    history_revision: String,
    older_turns: bool,
    permissions: Vec<MobilePermission>,
    turns: Vec<MobileTurn>,
    queue: Vec<MobileQueuedPrompt>,
}

#[derive(Serialize)]
struct MobilePermission {
    id: String,
    kind: &'static str,
}

#[derive(Serialize)]
struct MobileTurn {
    id: String,
    provider_id: Option<String>,
    prompt: String,
    status: String,
    text: String,
    truncated: bool,
    forwarded: Vec<String>,
    attachments: Vec<MobileAttachment>,
    #[cfg(target_os = "linux")]
    images: Vec<crate::mobile::media::Image>,
    tools: Vec<MobileTool>,
    tools_truncated: bool,
}

#[derive(Serialize)]
struct MobileTool {
    kind: &'static str,
    status: &'static str,
}

#[derive(Serialize)]
struct MobileQueuedPrompt {
    id: String,
    text: String,
    status: String,
    attachments: Vec<MobileAttachment>,
}

#[derive(Serialize)]
struct MobileAttachment {
    label: String,
    kind: String,
    mime_type: String,
    size_bytes: u64,
}

impl MobileAttachment {
    fn from_saved(data: &Value) -> impl Iterator<Item = Self> + '_ {
        data["attachments"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|file| {
                Some(Self {
                    label: file["label"].as_str()?.to_owned(),
                    kind: file["kind"].as_str()?.to_owned(),
                    mime_type: file["mime_type"].as_str()?.to_owned(),
                    size_bytes: file["size_bytes"].as_u64()?,
                })
            })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MobileQuestionAnswer {
    selected: Vec<usize>,
    custom: Option<String>,
}

impl Hub {
    pub(crate) fn mobile_question(&self, thread: &str, id: &str) -> Result<QuestionRequest> {
        let questions = self
            .pending_questions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (request, _) = questions.get(id).context("question_failed")?;
        ensure!(request.thread_id == thread, "question_failed");
        Ok(request.clone())
    }

    pub(crate) fn mobile_answer_question(
        &self,
        daemon: &Arc<Daemon>,
        thread: &str,
        id: &str,
        cancelled: bool,
        answers: Vec<MobileQuestionAnswer>,
    ) -> Result<()> {
        self.resolve_question(daemon, id, |request| {
            ensure!(request.thread_id == thread);
            if cancelled {
                ensure!(answers.is_empty());
            } else {
                ensure!(answers.len() == request.questions.len());
            }
            let answers = answers
                .into_iter()
                .zip(&request.questions)
                .map(|(answer, spec)| {
                    let mut selected = answer.selected;
                    selected.sort_unstable();
                    let custom = answer
                        .custom
                        .map(|text| text.trim().to_owned())
                        .filter(|text| !text.is_empty());
                    ensure!(custom.as_ref().is_none_or(|text| text.len() <= 1024));
                    ensure!(
                        spec.multi_select || selected.len() + usize::from(custom.is_some()) <= 1
                    );
                    ensure!(selected.windows(2).all(|pair| pair[0] != pair[1]));
                    let selected = selected
                        .into_iter()
                        .map(|index| spec.options.get(index).cloned().context("invalid option"))
                        .collect::<Result<Vec<_>>>()?;
                    Ok(flux_protocol::QuestionAnswer {
                        question: spec.question.clone(),
                        selected,
                        custom,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(QuestionResponse {
                request_id: id.to_owned(),
                cancelled,
                answers,
            })
        })
    }

    pub(crate) fn mobile_providers(&self, daemon: &Daemon) -> Value {
        json!(
            providers(daemon)
                .into_iter()
                .filter(|provider| provider.available)
                .map(|provider| json!({
                    "id": provider.id,
                    "label": provider.label.as_deref().unwrap_or(&provider.id),
                }))
                .collect::<Vec<_>>()
        )
    }

    pub(crate) fn mobile_load_options(&self, daemon: &Arc<Daemon>, thread: &str) -> Result<()> {
        let session = self.session(daemon, thread)?;
        let mut live = session.live();
        if live.commands.is_none() {
            session.ensure_mobile_config_idle(daemon, &live)?;
            session.start(daemon, &mut live, None)?;
        }
        Ok(())
    }

    pub(crate) fn mobile_set_provider(
        &self,
        daemon: &Arc<Daemon>,
        thread: &str,
        provider: String,
    ) -> Result<()> {
        self.session(daemon, thread)?
            .change_provider(daemon, provider, None, false)
    }

    pub(crate) fn mobile_set_config(
        &self,
        daemon: &Arc<Daemon>,
        thread: &str,
        provider: &str,
        config_id: String,
        value: String,
    ) -> Result<()> {
        let session = self.session(daemon, thread)?;
        let mut live = session.live();
        session.ensure_mobile_config_idle(daemon, &live)?;
        let current_provider: String = daemon.db().query_row(
            "SELECT provider_id FROM agent_threads WHERE id = ?1",
            [thread],
            |row| row.get(0),
        )?;
        ensure!(current_provider == provider, "provider changed");
        let option = live.config_options.iter().find(|option| {
            option.id == config_id
                && matches!(option.category.as_str(), "model" | "thought_level")
                && option.options.iter().any(|choice| choice.value == value)
        });
        ensure!(
            live.options_ready == Some(true) && option.is_some(),
            "unsupported configuration choice"
        );
        let sender = live.commands.as_ref().context("agent unavailable")?;
        sender.try_send(Command::SetConfig {
            config_id,
            value,
            thread_scoped: true,
        })?;
        live.mobile_config_update = MobileConfigUpdate::Applying;
        Ok(())
    }

    pub(crate) fn mobile_prompt(
        &self,
        daemon: &Arc<Daemon>,
        thread: &str,
        text: String,
        attachments: Vec<ChatAttachment>,
    ) -> Result<Option<String>> {
        self.session(daemon, thread)?.prompt_tracked(
            daemon,
            text,
            None,
            attachments,
            false,
            false,
            None,
            None,
        )
    }

    pub(crate) fn mobile_resolve(
        &self,
        daemon: &Arc<Daemon>,
        thread: &str,
        id: &str,
        decision: MobileDecision,
    ) -> Result<()> {
        let (answer, allow_all) = match decision {
            MobileDecision::ApproveOnce => (Answer::ApproveOnce, false),
            MobileDecision::Deny => (Answer::Deny, false),
            MobileDecision::AllowAll => (Answer::ApproveOnce, true),
        };
        self.session(daemon, thread)?.resolve_matching(
            daemon,
            |live| {
                live.pending
                    .iter()
                    .find_map(|(request, pending)| (pending.mobile_id == id).then_some(*request))
            },
            answer,
            allow_all,
        )
    }

    pub(crate) fn mobile_set_mode(
        &self,
        daemon: &Daemon,
        thread: &str,
        mode: PermissionMode,
    ) -> Result<&'static str> {
        let session = self.session(daemon, thread)?;
        session.update_mode(daemon, &mut session.live(), mode, false)?;
        Ok(mode.as_str())
    }

    pub(crate) fn mobile_state(
        &self,
        daemon: &Daemon,
        thread: &str,
        title: String,
    ) -> Result<MobileState> {
        let session = self.session(daemon, thread)?;
        let live = session.live();
        ensure!(!live.retired, "thread unavailable");
        let question_id = self
            .pending_questions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|(request, _)| request.thread_id == thread)
            .map(|(request, _)| request.request_id.as_str())
            .min()
            .map(str::to_owned);
        let waiting_desktop =
            self.awaiting_credentials(thread) || self.awaiting_worktree_approval(thread);
        let can_configure = session.ensure_mobile_config_idle(daemon, &live).is_ok();
        let db = daemon.db();
        let provider_id = db.query_row(
            "SELECT provider_id FROM agent_threads WHERE id = ?1",
            [thread],
            |row| row.get(0),
        )?;
        let history_head = db.query_row(
            "SELECT max(turn_number) FROM agent_turns WHERE thread_id = ?1
             AND status IN ('completed', 'cancelled', 'error')",
            [thread],
            |row| row.get(0),
        )?;
        let mut history = db.prepare(
            "SELECT id, user_prompt, status, assistant_text, provider_id FROM agent_turns
             WHERE thread_id = ?1 ORDER BY turn_number DESC LIMIT 9",
        )?;
        let mut forwards = db.prepare(
            "SELECT json_extract(payload, '$.text') FROM agent_events WHERE thread_id = ?1 AND turn_id = ?2
             AND kind = 'steer' ORDER BY id DESC LIMIT 8",
        )?;
        let mut tool_events = db.prepare(
            "SELECT json_extract(payload, '$.toolCallId'),
                    json_extract(payload, '$.kind'), json_extract(payload, '$.status')
             FROM agent_events WHERE thread_id = ?1 AND turn_id = ?2
             AND kind IN ('tool_call', 'tool_call_update') ORDER BY id DESC LIMIT 129",
        )?;
        let mut turn_attachments = db.prepare(
            "SELECT payload FROM agent_events WHERE thread_id = ?1 AND turn_id = ?2
             AND kind = 'attachments' ORDER BY id LIMIT 1",
        )?;
        let mut turns = Vec::new();
        let mut rows = history.query([thread])?;
        while turns.len() < 8 {
            let Some(row) = rows.next()? else { break };
            let id: String = row.get(0)?;
            let forwarded = forwards
                .query_map(params![thread, id], |row| {
                    let text: Option<String> = row.get(0)?;
                    Ok(preview(text.as_deref().unwrap_or_default(), 512))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let saved: Option<String> = row.get(3)?;
            let answer = live
                .turn
                .as_ref()
                .filter(|turn| turn.id == id)
                .map(|turn| turn.answer.as_str())
                .or(saved.as_deref())
                .unwrap_or_default();
            let events = tool_events
                .query_map(params![thread, id], |row| {
                    Ok((row.get::<_, Option<String>>(0)?, row.get(1)?, row.get(2)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let saved_attachments: Option<String> = turn_attachments
                .query_row(params![thread, id], |row| row.get(0))
                .optional()?;
            let attachments = saved_attachments
                .and_then(|payload| serde_json::from_str::<Value>(&payload).ok())
                .map(|data| {
                    MobileAttachment::from_saved(&data)
                        .take(MAX_CHAT_ATTACHMENTS)
                        .map(|mut file| {
                            file.label = preview(&file.label, 256);
                            file
                        })
                        .collect()
                })
                .unwrap_or_default();
            let (tools, tools_truncated) = summarize_tools(events);
            let status = if !live.pending.is_empty()
                && live.turn.as_ref().is_some_and(|turn| turn.id == id)
            {
                "waiting_approval".to_owned()
            } else {
                row.get(2)?
            };
            turns.push(MobileTurn {
                #[cfg(target_os = "linux")]
                images: self
                    .mobile_media
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&db, thread, &id)?,
                id,
                provider_id: row.get(4)?,
                prompt: preview(&row.get::<_, String>(1)?, 2048),
                status,
                text: preview(answer, 12_288),
                truncated: answer.chars().nth(12_288).is_some(),
                forwarded: forwarded.into_iter().rev().collect(),
                attachments,
                tools,
                tools_truncated,
            });
        }
        let older_turns = rows.next()?.is_some();
        turns.reverse();
        Ok(MobileState {
            title,
            provider_id,
            options_status: if live.commands.is_none() {
                if live.options_failed {
                    "failed"
                } else {
                    "idle"
                }
            } else if live.options_ready.is_some() {
                "ready"
            } else {
                "loading"
            },
            config_options: if live.commands.is_some() && live.options_ready == Some(true) {
                mobile_options(&live.config_options)
            } else {
                Vec::new()
            },
            config_update: live.mobile_config_update,
            can_configure,
            mode: live.mode.as_str(),
            waiting_desktop,
            question_id,
            history_head,
            history_revision: live.mobile_history_revision.clone(),
            older_turns,
            permissions: live
                .pending
                .values()
                .take(12)
                .map(|pending| MobilePermission {
                    id: pending.mobile_id.clone(),
                    kind: tool_kind(pending.view["kind"].as_str()),
                })
                .collect(),
            turns,
            queue: live
                .queued_prompts
                .iter()
                .take(12)
                .map(|item| MobileQueuedPrompt {
                    id: item.id.clone(),
                    text: preview(&item.text, 512),
                    status: item.status.clone(),
                    attachments: item
                        .attachments
                        .iter()
                        .take(MAX_CHAT_ATTACHMENTS)
                        .map(|file| MobileAttachment {
                            label: preview(&file.label, 256),
                            kind: file.kind.clone(),
                            mime_type: file.mime_type.clone(),
                            size_bytes: file.size_bytes,
                        })
                        .collect(),
                })
                .collect(),
        })
    }
}

fn mobile_options(options: &[ConfigOption]) -> Vec<ConfigOption> {
    options
        .iter()
        .filter(|option| matches!(option.category.as_str(), "model" | "thought_level"))
        .take(4)
        .map(|option| {
            let mut option = option.clone();
            option.options.truncate(100);
            option
        })
        .collect()
}

type ToolEvent = (Option<String>, Option<String>, Option<String>);

fn summarize_tools(events: Vec<ToolEvent>) -> (Vec<MobileTool>, bool) {
    let truncated = events.len() > 128;
    let mut tools = mobile_tools(events.into_iter().take(128).rev());
    let first = tools.len().saturating_sub(12);
    (tools.split_off(first), truncated || first > 0)
}

fn mobile_tools(events: impl IntoIterator<Item = ToolEvent>) -> Vec<MobileTool> {
    let mut tools = Vec::<MobileTool>::new();
    let mut index = HashMap::new();
    for (id, kind, status) in events {
        let Some(id) = id else { continue };
        let at = *index.entry(id).or_insert_with(|| {
            tools.push(MobileTool {
                kind: "other",
                status: "unknown",
            });
            tools.len() - 1
        });
        if kind.is_some() {
            tools[at].kind = tool_kind(kind.as_deref());
        }
        if let Some(status) = status.as_deref() {
            tools[at].status = match status {
                "pending" => "pending",
                "in_progress" => "in_progress",
                "completed" => "completed",
                "failed" => "failed",
                _ => "unknown",
            };
        }
    }
    tools
}

fn tool_kind(kind: Option<&str>) -> &'static str {
    match kind {
        Some("read") => "read",
        Some("edit") => "edit",
        Some("delete") => "delete",
        Some("move") => "move",
        Some("search") => "search",
        Some("execute") => "execute",
        Some("think") => "think",
        Some("fetch") => "fetch",
        Some("switch_mode") => "switch_mode",
        _ => "other",
    }
}

fn preview(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}
