//! Tarefas delegadas: acompanhamentos, subagentes e a fila de cada pasta.

use super::*;

impl Hub {
    pub(super) fn awaiting_worktree_approval(&self, thread: &str) -> bool {
        self.pending_worktree_requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .any(|request| request.thread_id == thread)
    }

    pub(super) fn followups_snapshot(&self, daemon: &Daemon) -> Vec<FollowupTask> {
        let mut guard = self.followups.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_empty()
            && let Ok(Some(raw)) = daemon
                .db()
                .query_row(
                    "SELECT value_json FROM plugin_kv WHERE plugin_id = 'flux:followups' AND key = 'tasks'",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .optional()
            && let Ok(saved) = serde_json::from_str::<Vec<FollowupTask>>(&raw)
        {
            for task in saved {
                guard.insert(task.id.clone(), task);
            }
        }
        guard.values().cloned().collect()
    }

    pub(super) fn persist_followups(&self, daemon: &Daemon) {
        let items: Vec<FollowupTask> = self
            .followups
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        if let Ok(json) = serde_json::to_string(&items)
            && let Err(error) = daemon.db().execute(
                "INSERT INTO plugin_kv (plugin_id, key, value_json, updated_at)
                 VALUES ('flux:followups', 'tasks', ?1, ?2)
                 ON CONFLICT(plugin_id, key) DO UPDATE
                 SET value_json = excluded.value_json, updated_at = excluded.updated_at",
                params![json, now()],
            )
        {
            eprintln!("Follow-ups salvos: {error:#}");
        }
    }

    pub(super) fn drain_thread_queue(&self, daemon: &Arc<Daemon>, thread_id: &str) {
        let Some(session) = self.existing_session(thread_id) else {
            return;
        };
        session.drain_queue(daemon);
    }

    pub(super) fn list_followups(
        &self,
        daemon: &Daemon,
        parent_thread_id: Option<&str>,
    ) -> Vec<FollowupTask> {
        let mut out: Vec<FollowupTask> = self
            .followups_snapshot(daemon)
            .into_iter()
            .filter(|f| parent_thread_id.is_none_or(|pid| f.parent_thread_id == pid))
            .collect();
        out.sort_by_key(|f| f.created_at);
        out
    }

    pub(super) fn resolve_worktree_approval(
        &self,
        daemon: &Arc<Daemon>,
        request_id: &str,
        approved: bool,
    ) -> Result<Value> {
        let _handoff = self
            .bot_handoff_lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let req = self
            .pending_worktree_requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(request_id)
            .context(tr!(
                "pedido de aprovação de worktree não encontrado ou já resolvido",
                "worktree approval request not found or already resolved"
            ))?;
        let status = if approved { "approved" } else { "rejected" };
        self.emit_credential_event(
            daemon,
            &req.thread_id,
            "worktree_approval_resolved",
            json!({
                "request_id": req.request_id,
                "thread_id": req.thread_id,
                "status": status,
            }),
        );
        let task = if approved {
            self.spawn_followup_internal(
                daemon,
                &req.thread_id,
                &req.prompt,
                Some(&req.title),
                &req.mode,
                true,
            )?
        } else {
            // Recusada: não cria worktree e aguarda a tarefa atual no workspace original.
            self.spawn_followup_internal(
                daemon,
                &req.thread_id,
                &req.prompt,
                Some(&req.title),
                "wait",
                false,
            )?
        };
        Ok(json!({
            "request_id": req.request_id,
            "status": status,
            "task": task,
        }))
    }

    pub(super) fn create_followup_task(
        &self,
        daemon: &Arc<Daemon>,
        params: Value,
    ) -> Result<Value> {
        let _handoff = self
            .bot_handoff_lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let parent_thread_id = params["parent_thread_id"]
            .as_str()
            .context(tr!("faltou parent_thread_id", "missing parent_thread_id"))?
            .to_owned();
        ensure!(
            self.child(parent_thread_id.trim()).is_none(),
            tr!("subagentes não podem delegar", "subagents cannot delegate")
        );
        super::bot_delegation::ensure_available(&daemon.db(), &parent_thread_id)?;
        let prompt = params["prompt"]
            .as_str()
            .context(tr!("faltou prompt", "missing prompt"))?
            .trim()
            .to_owned();
        ensure!(!prompt.is_empty(), "prompt vazio");
        let mode = params
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("wait")
            .to_owned();
        let use_worktree = params
            .get("use_worktree")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let raw_title = params
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        if use_worktree {
            let title = raw_title
                .clone()
                .unwrap_or_else(|| prompt.chars().take(42).collect());
            let req = WorktreeApprovalRequest {
                request_id: new_id("wtreq"),
                thread_id: parent_thread_id.clone(),
                title,
                prompt,
                status: "pending".into(),
                mode,
                created_at: now(),
            };
            self.pending_worktree_requests
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(req.request_id.clone(), req.clone());
            self.emit_credential_event(
                daemon,
                &parent_thread_id,
                "worktree_approval_requested",
                json!({ "request": req }),
            );
            return Ok(json!({
                "pending_approval": true,
                "request": req,
            }));
        }

        let task = self.spawn_followup_internal(
            daemon,
            &parent_thread_id,
            &prompt,
            raw_title.as_deref(),
            &mode,
            false,
        )?;
        serde_json::to_value(task).map_err(Into::into)
    }

    pub(super) fn spawn_followup_internal(
        &self,
        daemon: &Arc<Daemon>,
        parent_thread_id: &str,
        prompt: &str,
        raw_title: Option<&str>,
        mode: &str,
        use_worktree: bool,
    ) -> Result<FollowupTask> {
        super::bot_delegation::ensure_available(&daemon.db(), parent_thread_id)?;
        let (parent_ws_id, parent_provider_id, parent_mode_str): (String, String, String) = daemon
            .db()
            .query_row(
                "SELECT workspace_id, provider_id, permission_mode FROM agent_threads WHERE id = ?1",
                [parent_thread_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?
            .with_context(|| trf!("thread pai não encontrada: {parent_thread_id}", "parent thread not found: {parent_thread_id}"))?;

        let target_ws_id = if use_worktree {
            let db = daemon.db();
            let ws = workspace::find(&db, &parent_ws_id)?;
            drop(db);
            let slug = format!("followup-{:x}", since_epoch().as_millis());
            let new_ws = daemon.workspace_call(
                "workspace.create",
                json!({
                    "project_id": ws.project_id,
                    "name": slug,
                }),
            )?;
            new_ws["id"]
                .as_str()
                .context(tr!(
                    "workspace.create não retornou id",
                    "workspace.create did not return an id"
                ))?
                .to_owned()
        } else {
            parent_ws_id.clone()
        };

        let title = raw_title
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| prompt.chars().take(42).collect());
        let parent_mode = parse_permission_mode(&parent_mode_str);
        let thread = create(
            daemon,
            Create {
                workspace_id: target_ws_id.clone(),
                provider_id: Some(parent_provider_id),
                mode: parent_mode,
            },
        )?;
        let _ = self.rename_thread(daemon, &thread.id, &title);

        let (task, start) = {
            let _scheduling = self
                .followup_schedule
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let _ = self.followups_snapshot(daemon);
            let parent_busy = self.thread_busy(parent_thread_id);
            // O daemon impõe espera quando o workspace já está ocupado; worktree nova é isolada.
            let workspace_busy = self.workspace_busy(&target_ws_id, Some(thread.id.as_str()));
            let should_wait = (mode != "parallel" && parent_busy) || workspace_busy;

            let task = FollowupTask {
                id: new_id("fu"),
                parent_thread_id: parent_thread_id.to_owned(),
                thread_id: thread.id.clone(),
                workspace_id: target_ws_id,
                title,
                prompt: prompt.to_owned(),
                status: if should_wait { "waiting" } else { "running" }.into(),
                use_worktree,
                hidden: false,
                include_memory: false,
                memory_explicit_projects_only: false,
                summary: None,
                created_at: now(),
                finished_at: None,
            };
            self.followups
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(task.id.clone(), task.clone());
            self.persist_followups(daemon);
            (task, !should_wait)
        };
        self.emit_credential_event(
            daemon,
            parent_thread_id,
            "followup_updated",
            json!({ "task": task }),
        );

        if start {
            let child_session = self.session(daemon, &thread.id)?;
            let _ = child_session.prompt(daemon, prompt.to_owned(), None, Vec::new(), false, false);
        }
        Ok(task)
    }

    pub(super) fn complete_followup_for_thread(
        &self,
        daemon: &Daemon,
        thread_id: &str,
        status: &str,
        answer: &str,
    ) {
        let _ = self.followups_snapshot(daemon);
        let updated = {
            let mut guard = self.followups.lock().unwrap_or_else(|e| e.into_inner());
            let Some(task) = guard
                .values_mut()
                .find(|f| f.thread_id == thread_id && !f.hidden)
            else {
                return;
            };
            task.status = if status == "completed" {
                "completed".into()
            } else {
                "failed".into()
            };
            task.hidden = true;
            task.finished_at = Some(now());
            let trimmed = answer.trim();
            task.summary = Some(if trimmed.is_empty() {
                format!("Tarefa finalizada ({}).", task.status)
            } else {
                trimmed.chars().take(240).collect()
            });
            task.clone()
        };
        self.persist_followups(daemon);
        self.emit_credential_event(
            daemon,
            &updated.parent_thread_id,
            "followup_completed",
            json!({ "task": updated }),
        );
    }

    pub(super) fn thread_busy(&self, thread_id: &str) -> bool {
        self.existing_session(thread_id)
            .is_some_and(|session| session.live().turn.is_some())
            || self.awaiting_user_response(thread_id)
    }

    /// Reavalia todos os follow-ups em espera quando qualquer workspace é liberado.
    /// Respeita a espera do pai e reserva no máximo uma tarefa por workspace.
    pub(super) fn release_waiting_followups(&self, daemon: &Arc<Daemon>) {
        let _scheduling = self
            .followup_schedule
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _ = self.followups_snapshot(daemon);
        let mut waiting: Vec<(i64, String)> = {
            let guard = self.followups.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .values()
                .filter(|task| task.status == "waiting")
                .map(|task| (task.created_at, task.id.clone()))
                .collect()
        };
        waiting.sort_by_key(|task| task.0);
        let mut to_start = Vec::new();
        for (_, id) in waiting {
            let Some((workspace_id, thread_id, parent_thread_id)) = ({
                let guard = self.followups.lock().unwrap_or_else(|e| e.into_inner());
                guard.get(&id).map(|task| {
                    (
                        task.workspace_id.clone(),
                        task.thread_id.clone(),
                        task.parent_thread_id.clone(),
                    )
                })
            }) else {
                continue;
            };
            if self.thread_busy(&parent_thread_id) {
                continue;
            }
            // Um por workspace por vez; a marcação `running` abaixo já bloqueia os seguintes.
            if self.workspace_busy(&workspace_id, Some(thread_id.as_str())) {
                continue;
            }
            let task = {
                let mut guard = self.followups.lock().unwrap_or_else(|e| e.into_inner());
                let Some(task) = guard.get_mut(&id) else {
                    continue;
                };
                if task.status != "waiting" {
                    continue;
                }
                task.status = "running".into();
                task.clone()
            };
            to_start.push(task);
        }
        if to_start.is_empty() {
            return;
        }
        self.persist_followups(daemon);
        for task in to_start {
            self.emit_credential_event(
                daemon,
                &task.parent_thread_id,
                "followup_updated",
                json!({ "task": task }),
            );
            let started = self.session(daemon, &task.thread_id).and_then(|s| {
                s.prompt(
                    daemon,
                    task.prompt.clone(),
                    None,
                    Vec::new(),
                    task.include_memory,
                    task.memory_explicit_projects_only,
                )
            });
            if let Err(err) = started {
                self.complete_followup_for_thread(
                    daemon,
                    &task.thread_id,
                    "error",
                    &trf!(
                        "Falha ao iniciar follow-up: {err}",
                        "Failed to start the follow-up: {err}"
                    ),
                );
            }
        }
    }

    pub(super) fn cancel_task_credentials(&self, task_id: &str) {
        let immediate: Vec<PendingCredential> = {
            let mut guard = self
                .pending_credentials
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut pending_ids = Vec::new();
            for (k, entry) in guard.iter() {
                if entry.req.requested_by_task_id.as_deref() == Some(task_id) {
                    entry.cancel.store(true, Ordering::SeqCst);
                    if entry.req.status != CredentialStatus::Running {
                        pending_ids.push(k.clone());
                    }
                }
            }
            pending_ids
                .into_iter()
                .filter_map(|id| guard.remove(&id))
                .collect()
        };
        for mut entry in immediate {
            let resp = CredentialResponse {
                request_id: entry.req.request_id.clone(),
                thread_id: entry.req.thread_id.clone(),
                status: CredentialStatus::Cancelled,
            };
            if let Some(tx) = entry.reply.take() {
                let _ = tx.send(resp.clone());
            }
            self.emit_credential_event_existing(
                &resp.thread_id,
                "credential_resolved",
                json!({ "response": resp }),
            );
        }
    }

    pub(super) fn emit_subagent_event(
        &self,
        parent_thread_id: &str,
        kind: &str,
        info: &SubagentInfo,
    ) {
        if let Some(session) = self.existing_session(parent_thread_id) {
            let live = session.live();
            session.send(&live, kind, json!({ "subagent": info }));
        }
    }

    pub(super) fn list_subagents(&self, parent_thread_id: Option<&str>) -> Vec<SubagentInfo> {
        let guard = self.subagents.lock().unwrap_or_else(|e| e.into_inner());
        let mut items: Vec<SubagentInfo> = guard
            .values()
            .filter(|e| parent_thread_id.is_none_or(|pid| e.info.parent_thread_id == pid))
            .map(|e| e.info.clone())
            .collect();
        items.sort_by(|a, b| {
            a.started_at
                .cmp(&b.started_at)
                .then_with(|| a.task_id.cmp(&b.task_id))
        });
        items
    }

    pub(super) fn task_status(&self, task_id: &str) -> Result<SubagentInfo> {
        self.subagents
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(task_id)
            .map(|e| e.info.clone())
            .with_context(|| {
                trf!(
                    "subagente não encontrado: {task_id}",
                    "subagent not found: {task_id}"
                )
            })
    }

    pub(super) fn update_subagent_model(&self, daemon: &Daemon, task_id: &str, model: String) {
        let updated = {
            let mut guard = self.subagents.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = guard.get_mut(task_id) else {
                return;
            };
            if entry.info.status != SubagentStatus::Working {
                return;
            }
            entry.info.model = Some(model);
            entry.info.clone()
        };
        subagents::save(&daemon.db(), &updated);
        self.emit_subagent_event(&updated.parent_thread_id, "subagent_updated", &updated);
    }

    pub(super) fn finish_subagent(
        &self,
        daemon: &Daemon,
        task_id: &str,
        status: SubagentStatus,
        summary: Option<String>,
        error: Option<String>,
        worktree_commit: Option<String>,
    ) {
        let updated = {
            let mut guard = self.subagents.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = guard.get_mut(task_id) else {
                return;
            };
            if entry.info.status != SubagentStatus::Working {
                return;
            }
            entry.info.status = status;
            if summary.is_some() {
                entry.info.summary = summary;
            }
            if error.is_some() {
                entry.info.error = error;
            }
            entry.info.worktree_commit = worktree_commit;
            entry.info.finished_at = Some(now());
            let _ = entry.done_tx.send(status);
            entry.info.clone()
        };
        subagents::save(&daemon.db(), &updated);
        self.emit_subagent_event(&updated.parent_thread_id, "subagent_completed", &updated);
    }

    /// Espera a vez na fila da pasta; `None` se a tarefa for cancelada antes.
    pub(super) async fn wait_turn(
        &self,
        queue: Arc<tokio::sync::Mutex<()>>,
        task_id: &str,
        cancel: &AtomicBool,
        cancel_notify: &Notify,
    ) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        if let Ok(turn) = Arc::clone(&queue).try_lock_owned() {
            return Some(turn);
        }
        self.update_subagent_action(
            task_id,
            tr!("Na fila desta pasta…", "Queued for this folder…").into(),
        );
        // O mesmo future em todas as voltas: recriá-lo perderia o lugar na fila.
        let mut lock = std::pin::pin!(queue.lock_owned());
        while !cancel.load(Ordering::SeqCst) {
            tokio::select! {
                turn = &mut lock => return Some(turn),
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
                _ = cancel_notify.notified() => {}
            }
        }
        None
    }

    pub(super) fn update_subagent_action(&self, task_id: &str, action: String) {
        let updated = {
            let mut guard = self.subagents.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = guard.get_mut(task_id) else {
                return;
            };
            if entry.info.status != SubagentStatus::Working {
                return;
            }
            entry.info.last_action = Some(action);
            entry.info.clone()
        };
        self.emit_subagent_event(&updated.parent_thread_id, "subagent_updated", &updated);
    }

    /// Recria uma worktree temporária removida antes de um novo envio à conversa do subagente.
    pub(super) fn recover_child_worktree(
        &self,
        daemon: &Daemon,
        thread_id: &str,
        child: &subagents::Child,
    ) -> Result<Option<String>> {
        if child.isolation != "worktree" || child.cwd.is_dir() {
            return Ok(None);
        }
        ensure!(
            child.worktree_branch.is_none(),
            "Worktree de código não encontrada; restaure a branch no caminho original / code worktree missing; restore the branch at the original path"
        );
        let wt_root = &daemon.paths.worktrees;
        ensure!(
            child.cwd.is_absolute()
                && child.cwd.starts_with(wt_root)
                && !child
                    .cwd
                    .components()
                    .any(|c| matches!(c, Component::ParentDir)),
            tr!(
                "worktree do subagente fora do diretório gerenciado",
                "subagent worktree outside the managed directory"
            )
        );
        let workspace_root: String = daemon.db().query_row(
            "SELECT w.path FROM agent_threads t JOIN workspaces w ON w.id = t.workspace_id
             WHERE t.id = ?1",
            [thread_id],
            |row| row.get(0),
        )?;
        create_temp_worktree(Path::new(&workspace_root), &child.cwd).context(tr!(
            "não foi possível recriar a worktree do subagente",
            "could not recreate the subagent worktree"
        ))?;
        let base = git::head(&child.cwd);
        let updated = {
            let mut guard = self.subagents.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = guard
                .values_mut()
                .find(|e| e.info.child_thread_id == thread_id)
            else {
                return Ok(None);
            };
            entry.cwd = child.cwd.clone();
            entry.worktree_base = base;
            entry.info.clone()
        };
        subagents::save(&daemon.db(), &updated);
        Ok(Some(trf!(
            "A worktree deste subagente não existia mais e foi recriada vazia em {}; \
             alterações locais anteriores foram perdidas.",
            "This subagent's worktree no longer existed and was recreated empty at {}; previous local changes were lost.",
            child.cwd.display()
        )))
    }

    /// Há turno ativo (ou follow-up rodando) no workspace, exceto a thread indicada.
    /// Volta a conversa para antes de uma mensagem: os arquivos retornam ao checkpoint
    /// anterior a ela, e a mensagem e tudo o que veio depois saem do histórico.
    pub(super) fn rewind(&self, daemon: &Arc<Daemon>, id: &str, turn: u32) -> Result<Value> {
        let session = self.session(daemon, id)?;
        let (prompt, checkpoint): (String, Option<String>) = daemon.db().query_row(
            "SELECT user_prompt, checkpoint_ref FROM agent_turns
             WHERE thread_id = ?1 AND turn_number = ?2",
            params![id, turn],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let before: Option<u32> = checkpoint
            .as_deref()
            .and_then(|c| c.split_once(".."))
            .and_then(|(before, _)| before.parse().ok());
        let root = match self.child(id) {
            Some(child) => child.cwd,
            None => PathBuf::from(workspace::find(&daemon.db(), &session.workspace_id)?.path),
        };
        ensure!(
            !self.folder_in_use(&session.workspace_id, &root),
            tr!(
                "espere o agente terminar antes de voltar a conversa",
                "wait for the agent to finish before rewinding the chat"
            )
        );
        // Lidos antes de apagar: voltam para o campo junto com o texto.
        let attachments: Vec<Value> = {
            let db = daemon.db();
            let mut query = db.prepare(
                "SELECT e.payload FROM agent_events e JOIN agent_turns t ON t.id = e.turn_id
                 WHERE t.thread_id = ?1 AND t.turn_number = ?2 AND e.kind = 'attachments'
                 ORDER BY e.id",
            )?;
            query
                .query_map(params![id, turn], |row| row.get::<_, String>(0))?
                .filter_map(|row| serde_json::from_str::<Value>(&row.ok()?).ok())
                .filter_map(|data| data["attachments"].as_array().cloned())
                .flatten()
                .collect()
        };
        session.rewind(daemon, turn, before.map(|b| (root.as_path(), b)))?;
        Ok(json!({ "prompt": prompt, "turn": turn, "attachments": attachments }))
    }

    /// Algum agente, inclusive subagente, está trabalhando na pasta agora?
    pub(crate) fn folder_in_use(&self, ws_id: &str, path: &Path) -> bool {
        self.workspace_busy(ws_id, None)
            || self
                .subagents
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .any(|sub| sub.info.status == SubagentStatus::Working && sub.cwd == path)
    }

    pub(super) fn workspace_busy(&self, ws_id: &str, exclude: Option<&str>) -> bool {
        {
            let threads = self.threads.lock().unwrap_or_else(|e| e.into_inner());
            if threads.iter().any(|(id, session)| {
                Some(id.as_str()) != exclude
                    && session.workspace_id == ws_id
                    && session.live().turn.is_some()
            }) {
                return true;
            }
        }
        let followups = self.followups.lock().unwrap_or_else(|e| e.into_inner());
        followups.values().any(|task| {
            task.workspace_id == ws_id
                && task.status == "running"
                && Some(task.thread_id.as_str()) != exclude
        })
    }

    pub(super) fn update_subagent_usage(&self, task_id: &str, used: u64, size: u64) {
        let updated = {
            let mut guard = self.subagents.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = guard.get_mut(task_id) else {
                return;
            };
            if entry.info.status != SubagentStatus::Working {
                return;
            }
            if entry.info.context_used == Some(used) && entry.info.context_size == Some(size) {
                return;
            }
            entry.info.context_used = Some(used);
            entry.info.context_size = Some(size);
            entry.info.clone()
        };
        self.emit_subagent_event(&updated.parent_thread_id, "subagent_updated", &updated);
    }

    pub(super) fn cancel_subagent(&self, daemon: &Daemon, task_id: &str) -> Result<SubagentInfo> {
        let (parent_id, info, should_emit) = {
            let mut guard = self.subagents.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.get_mut(task_id).with_context(|| {
                trf!(
                    "subagente não encontrado: {task_id}",
                    "subagent not found: {task_id}"
                )
            })?;
            entry.cancel.store(true, Ordering::SeqCst);
            entry.cancel_notify.notify_waiters();
            if entry.info.status == SubagentStatus::Working {
                entry.info.status = SubagentStatus::Cancelled;
                entry.info.finished_at = Some(now());
                let _ = entry.done_tx.send(SubagentStatus::Cancelled);
                (
                    entry.info.parent_thread_id.clone(),
                    entry.info.clone(),
                    true,
                )
            } else {
                (
                    entry.info.parent_thread_id.clone(),
                    entry.info.clone(),
                    false,
                )
            }
        };
        if should_emit {
            subagents::save(&daemon.db(), &info);
            self.emit_subagent_event(&parent_id, "subagent_completed", &info);
        }
        self.cancel_task_credentials(task_id);
        daemon.vault.cancel_subagent(task_id);
        Ok(info)
    }

    pub(super) fn cancel_thread_subagents(&self, daemon: &Daemon, parent_thread_id: &str) {
        let ids: Vec<String> = {
            let guard = self.subagents.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .values()
                .filter(|e| {
                    e.info.parent_thread_id == parent_thread_id
                        && e.info.status == SubagentStatus::Working
                })
                .map(|e| e.info.task_id.clone())
                .collect()
        };
        for task_id in ids {
            let _ = self.cancel_subagent(daemon, &task_id);
        }
    }
}
