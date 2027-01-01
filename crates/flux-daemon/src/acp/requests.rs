//! Pedidos ao usuário (perguntas e credenciais) e a fila de mensagens.

use super::*;

impl Hub {
    pub(super) fn answer_question(
        &self,
        daemon: &Arc<Daemon>,
        resp: QuestionResponse,
    ) -> Result<()> {
        let id = resp.request_id.clone();
        self.resolve_question(daemon, &id, |_| Ok(resp))
    }

    pub(super) fn resolve_question(
        &self,
        daemon: &Arc<Daemon>,
        id: &str,
        answer: impl FnOnce(&QuestionRequest) -> Result<QuestionResponse>,
    ) -> Result<()> {
        let (req, tx, resp) = {
            let mut guard = self
                .pending_questions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let (req, _) = guard.get(id).context(tr!(
                "pergunta não encontrada ou já respondida",
                "question not found or already answered"
            ))?;
            let resp = answer(req)?;
            let (req, tx) = guard.remove(id).unwrap();
            (req, tx, resp)
        };
        let thread_id = req.thread_id.clone();
        if let Some(session) = self.existing_session(&thread_id) {
            let live = session.live();
            session.send(
                &live,
                "question_resolved",
                json!({ "thread_id": thread_id, "response": resp }),
            );
        } else if let Ok(session) = self.session(daemon, &thread_id) {
            let live = session.live();
            session.send(
                &live,
                "question_resolved",
                json!({ "thread_id": thread_id, "response": resp }),
            );
        }
        let _ = tx.send(resp);
        self.drain_thread_queue(daemon, &thread_id);
        Ok(())
    }

    pub(super) fn existing_session(&self, id: &str) -> Option<Arc<Session>> {
        self.threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    pub(super) fn cancel_thread_questions(&self, _daemon: &Daemon, thread_id: &str) {
        let cancelled: Vec<(QuestionRequest, oneshot::Sender<QuestionResponse>)> = {
            let mut guard = self
                .pending_questions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let ids: Vec<String> = guard
                .iter()
                .filter(|(_, (req, _))| req.thread_id == thread_id)
                .map(|(k, _)| k.clone())
                .collect();
            ids.into_iter().filter_map(|id| guard.remove(&id)).collect()
        };
        if cancelled.is_empty() {
            return;
        }
        let session = self.existing_session(thread_id);
        for (req, tx) in cancelled {
            let resp = QuestionResponse {
                request_id: req.request_id,
                cancelled: true,
                answers: Vec::new(),
            };
            if let Some(s) = &session {
                let live = s.live();
                s.send(
                    &live,
                    "question_resolved",
                    json!({ "thread_id": thread_id, "response": resp }),
                );
            }
            let _ = tx.send(resp);
        }
    }

    /// Resolve a conversa de origem quando a chamada vem de um subagente delegado.
    pub(super) fn resolve_origin_thread(&self, thread_id: &str) -> (String, Option<String>) {
        let guard = self.subagents.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.values().find(|e| e.info.child_thread_id == thread_id) {
            let origin = if entry.info.status == SubagentStatus::Working {
                entry.info.parent_thread_id.clone()
            } else {
                thread_id.to_owned()
            };
            return (origin, Some(entry.info.task_id.clone()));
        }
        (thread_id.to_owned(), None)
    }

    #[cfg(test)]
    pub(crate) fn insert_test_subagent(
        &self,
        task_id: &str,
        parent_thread_id: &str,
        child_thread_id: &str,
        provider: &str,
    ) {
        let (done_tx, _) = watch::channel(SubagentStatus::Working);
        self.subagents
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                task_id.to_owned(),
                SubagentEntry {
                    info: SubagentInfo {
                        task_id: task_id.to_owned(),
                        parent_thread_id: parent_thread_id.to_owned(),
                        child_thread_id: child_thread_id.to_owned(),
                        title: "Sub".into(),
                        role: "Executor".into(),
                        provider: provider.to_owned(),
                        model: None,
                        effort: None,
                        isolation: "shared".into(),
                        worktree_path: None,
                        worktree_branch: None,
                        worktree_commit: None,
                        project_id: None,
                        status: SubagentStatus::Working,
                        last_action: None,
                        summary: None,
                        error: None,
                        started_at: 1,
                        finished_at: None,
                        context_used: None,
                        context_size: None,
                    },
                    cwd: PathBuf::from("."),
                    worktree_base: None,
                    done_tx,
                    cancel: Arc::new(AtomicBool::new(false)),
                    cancel_notify: Arc::new(Notify::new()),
                },
            );
    }

    /// Resolve contexto real de escopo/provedor diretamente do SQLite e do registro de subagentes:
    /// usa o `provider_id` da thread **chamadora** (subagente não herda permissão do pai) e o
    /// `project_id`/`workspace_path` da thread de **origem**.
    pub(crate) fn caller_and_origin(
        &self,
        daemon: &Daemon,
        caller_thread: &str,
    ) -> Result<CallerOriginContext> {
        let (origin_thread_id, requested_by_task_id, delegated_meta) = {
            let guard = self.subagents.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard
                .values()
                .find(|e| e.info.child_thread_id == caller_thread)
            {
                (
                    if entry.info.status == SubagentStatus::Working {
                        entry.info.parent_thread_id.clone()
                    } else {
                        caller_thread.to_owned()
                    },
                    Some(entry.info.task_id.clone()),
                    Some((
                        entry.info.provider.clone(),
                        entry.info.isolation.clone(),
                        entry.cwd.clone(),
                        entry.info.project_id.is_some(),
                    )),
                )
            } else {
                (caller_thread.to_owned(), None, None)
            }
        };
        let db = daemon.db();
        let caller_provider_id = match &delegated_meta {
            Some((p, _, _, _)) => p.clone(),
            None => db
                .query_row(
                    "SELECT provider_id FROM agent_threads WHERE id = ?1",
                    [caller_thread],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
                .with_context(|| {
                    trf!(
                        "thread chamadora não encontrada: {caller_thread}",
                        "calling thread not found: {caller_thread}"
                    )
                })?,
        };
        let workspace_thread_id = if delegated_meta
            .as_ref()
            .is_some_and(|(_, _, _, scoped)| *scoped)
        {
            caller_thread
        } else {
            &origin_thread_id
        };
        let ws_id: String = db
            .query_row(
                "SELECT workspace_id FROM agent_threads WHERE id = ?1",
                [workspace_thread_id],
                |row| row.get(0),
            )
            .optional()?
            .with_context(|| {
                trf!(
                    "thread de origem não encontrada: {origin_thread_id}",
                    "origin thread not found: {origin_thread_id}"
                )
            })?;
        let ws = workspace::find(&db, &ws_id)?;
        let workspace_path = match delegated_meta {
            Some((_, isolation, sub_cwd, _)) if isolation == "worktree" => {
                if !sub_cwd.is_dir()
                    && let Some(child) = self.child(caller_thread)
                {
                    self.recover_child_worktree(daemon, caller_thread, &child)?;
                }
                let wt_root = std::fs::canonicalize(&daemon.paths.worktrees).context(tr!(
                    "diretório raiz de worktrees indisponível",
                    "worktrees root directory unavailable"
                ))?;
                let sub_canon = std::fs::canonicalize(&sub_cwd).context(tr!(
                    "worktree do subagente ausente ou inacessível",
                    "subagent worktree missing or not accessible"
                ))?;
                ensure!(
                    sub_canon.is_dir() && sub_canon.starts_with(&wt_root),
                    tr!(
                        "worktree do subagente fora do diretório gerenciado",
                        "subagent worktree outside the managed directory"
                    )
                );
                sub_canon
            }
            _ => PathBuf::from(ws.path),
        };
        Ok(CallerOriginContext {
            origin_thread_id,
            requested_by_task_id,
            caller_provider_id,
            workspace_id: ws_id,
            project_id: ws.project_id,
            workspace_path,
        })
    }

    pub(super) fn emit_credential_event(
        &self,
        daemon: &Daemon,
        thread_id: &str,
        kind: &str,
        data: Value,
    ) {
        if let Some(session) = self.existing_session(thread_id) {
            let live = session.live();
            session.send(&live, kind, data);
        } else if let Ok(session) = self.session(daemon, thread_id) {
            let live = session.live();
            session.send(&live, kind, data);
        }
    }

    pub(super) fn emit_credential_event_existing(&self, thread_id: &str, kind: &str, data: Value) {
        if let Some(session) = self.existing_session(thread_id) {
            let live = session.live();
            session.send(&live, kind, data);
        }
    }

    /// Registra um pedido privado de credenciais e aguarda execução, cancelamento ou expiração (10 min).
    pub(crate) async fn request_credentials(
        &self,
        daemon: &Arc<Daemon>,
        params: Value,
    ) -> Result<Value> {
        let caller_thread = params["thread_id"]
            .as_str()
            .context(tr!("faltou thread_id", "missing thread_id"))?
            .to_owned();
        let purpose = params["purpose"]
            .as_str()
            .context(tr!("faltou purpose", "missing purpose"))?
            .trim()
            .to_owned();
        let destination = params["destination"]
            .as_str()
            .context(tr!("faltou destination", "missing destination"))?
            .trim()
            .to_owned();
        let command: Vec<String> =
            serde_json::from_value(params["command"].clone()).context(tr!(
                "command inválido (esperado array de strings)",
                "invalid command (expected an array of strings)"
            ))?;
        let fields: Vec<CredentialFieldSpec> = serde_json::from_value(params["fields"].clone())
            .context(tr!("fields inválidos", "invalid fields"))?;
        validate_credential_request_spec(&purpose, &destination, &command, &fields)
            .map_err(|e| anyhow::anyhow!(e))?;

        let (origin_thread_id, requested_by_task_id) = self.resolve_origin_thread(&caller_thread);
        let session = self.session(daemon, &origin_thread_id)?;

        let created_at = now();
        let expires_at = created_at + CREDENTIAL_TTL_SECS;
        let request_id = new_id("cred");
        let req = CredentialRequest {
            request_id: request_id.clone(),
            thread_id: origin_thread_id.clone(),
            requested_by_task_id,
            purpose,
            destination,
            command,
            fields,
            created_at,
            expires_at,
            status: CredentialStatus::Pending,
        };
        let auth_token = crate::credentials::random_hex(16)?;
        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self
                .pending_credentials
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.insert(
                request_id.clone(),
                PendingCredential {
                    req: req.clone(),
                    auth_token: auth_token.clone(),
                    cancel: Arc::new(AtomicBool::new(false)),
                    expired: Arc::new(AtomicBool::new(false)),
                    reply: Some(tx),
                },
            );
        }
        {
            let live = session.live();
            // Nunca incluir `auth_token` no broadcast de eventos (qualquer cliente em
            // `daemon.sock` pode assinar `acp.thread_history`). A UI obtém o token
            // exclusivamente via `acp.pending_credentials` no canal privado `--ui-fd`.
            session.send(&live, "credential_opened", json!({ "request": req }));
        }

        tokio::pin!(rx);
        let response = tokio::select! {
            res = &mut rx => res.unwrap_or(CredentialResponse {
                request_id: request_id.clone(),
                thread_id: origin_thread_id.clone(),
                status: CredentialStatus::Cancelled,
            }),
            _ = tokio::time::sleep(Duration::from_secs(CREDENTIAL_TTL_SECS as u64)) => {
                let expired = {
                    let mut guard = self
                        .pending_credentials
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    match guard.get(&request_id) {
                        Some(entry) if entry.req.status == CredentialStatus::Pending => {
                            let mut removed = guard.remove(&request_id).unwrap();
                            removed.expired.store(true, Ordering::SeqCst);
                            let resp = CredentialResponse {
                                request_id: request_id.clone(),
                                thread_id: origin_thread_id.clone(),
                                status: CredentialStatus::Expired,
                            };
                            let _ = removed.reply.take();
                            Some(resp)
                        }
                        Some(entry) => {
                            entry.expired.store(true, Ordering::SeqCst);
                            None
                        }
                        None => None,
                    }
                };
                if let Some(resp) = expired {
                    self.emit_credential_event(
                        daemon,
                        &origin_thread_id,
                        "credential_resolved",
                        json!({ "response": resp }),
                    );
                    resp
                } else {
                    // Estava em execução: aguarda o runner encerrar o processo e apagar os arquivos.
                    rx.await.unwrap_or(CredentialResponse {
                        request_id,
                        thread_id: origin_thread_id,
                        status: CredentialStatus::Expired,
                    })
                }
            }
        };
        serde_json::to_value(response).map_err(Into::into)
    }

    /// Recebe valores privados da UI, grava em arquivos temporários `0600`, executa o comando
    /// conforme as permissões da conversa e apaga tudo ao finalizar. Nunca retorna valores nem saída.
    pub(crate) async fn submit_credentials(
        &self,
        daemon: &Arc<Daemon>,
        params: Value,
    ) -> Result<Value> {
        let mut params_guard = crate::credentials::ZeroizeJson(params);
        let params = &mut params_guard.0;
        let request_id = params["request_id"]
            .as_str()
            .context(tr!("faltou request_id", "missing request_id"))?
            .to_owned();
        let supplied_token = match params["auth_token"].take() {
            Value::String(s) => zeroize::Zeroizing::new(s),
            mut other => {
                crate::credentials::zeroize_json_value(&mut other);
                zeroize::Zeroizing::new(String::new())
            }
        };
        let mut values_json = crate::credentials::ZeroizeJson(params["values"].take());
        crate::credentials::zeroize_json_value(params);
        let mut values = crate::credentials::take_secret_string_map(&mut values_json.0, true)?;

        let validation = (|| -> Result<ValidatedSubmission> {
            let current_ts = now();
            // 1. Lê metadados e valida token efêmero de autorização emitido apenas para a UI.
            let req_snapshot = {
                let mut guard = self
                    .pending_credentials
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let entry = guard.get(&request_id).context(tr!(
                    "pedido de credenciais não encontrado, expirado ou já executado",
                    "credential request not found, expired or already executed"
                ))?;
                ensure!(
                    !supplied_token.is_empty()
                        && crate::credentials::constant_time_eq(&supplied_token, &entry.auth_token),
                    tr!(
                        "token de autorização de credenciais ausente ou inválido",
                        "credential authorization token missing or invalid"
                    )
                );
                ensure!(
                    entry.req.status == CredentialStatus::Pending,
                    tr!(
                        "pedido de credenciais não está aguardando autorização",
                        "credential request is not waiting for authorization"
                    )
                );
                if current_ts >= entry.req.expires_at {
                    let mut removed = guard.remove(&request_id).unwrap();
                    removed.expired.store(true, Ordering::SeqCst);
                    let resp = CredentialResponse {
                        request_id: request_id.clone(),
                        thread_id: removed.req.thread_id.clone(),
                        status: CredentialStatus::Expired,
                    };
                    if let Some(tx) = removed.reply.take() {
                        let _ = tx.send(resp.clone());
                    }
                    self.emit_credential_event(
                        daemon,
                        &resp.thread_id,
                        "credential_resolved",
                        json!({ "response": resp }),
                    );
                    bail!(tr!(
                        "pedido de credenciais expirado",
                        "credential request expired"
                    ));
                }
                for key in values.keys() {
                    ensure!(
                        entry.req.fields.iter().any(|f| &f.name == key),
                        tr!(
                            "campo desconhecido no pedido de credenciais",
                            "unknown field in the credential request"
                        )
                    );
                }
                for field in &entry.req.fields {
                    let val = values.get(&field.name).map(String::as_str).unwrap_or("");
                    if field.required {
                        ensure!(
                            !val.is_empty(),
                            trf!(
                                "campo obrigatório não preenchido: {}",
                                "required field not filled in: {}",
                                field.name
                            )
                        );
                    }
                    ensure!(
                        val.len() <= MAX_CREDENTIAL_VALUE_BYTES,
                        tr!(
                            "valor do campo excede o limite permitido",
                            "field value exceeds the allowed limit"
                        )
                    );
                }
                entry.req.clone()
            };

            // 2. Valida thread, workspace e modo de permissão ANTES de transicionar para Running.
            let (cwd, mode) = {
                let db = daemon.db();
                let (ws_id, mode_str): (String, String) = db
                    .query_row(
                        "SELECT workspace_id, permission_mode FROM agent_threads WHERE id = ?1",
                        [&req_snapshot.thread_id],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?
                    .with_context(|| {
                        trf!(
                            "thread de origem não encontrada: {}",
                            "origin thread not found: {}",
                            req_snapshot.thread_id
                        )
                    })?;
                let ws_path = PathBuf::from(workspace::find(&db, &ws_id)?.path);
                let mode = parse_permission_mode(&mode_str).unwrap_or(PermissionMode::Ask);
                (ws_path, mode)
            };
            let program = req_snapshot
                .command
                .first()
                .map(String::as_str)
                .unwrap_or("");
            ensure!(
                !program.trim().is_empty() && !program.chars().any(char::is_control),
                tr!("comando inválido", "invalid command")
            );
            // Em todos os modos (ask, auto_edit, autonomous) a execução exige autorização
            // explícita via card privado + token efêmero validado acima.
            ensure!(
                cwd.is_dir(),
                trf!(
                    "diretório do workspace da conversa não existe: {}",
                    "chat workspace directory does not exist: {}",
                    cwd.display()
                )
            );
            let _ = mode;

            // 3. Só agora faz a transição atômica Pending -> Running.
            let (req, cancel, expired) = {
                let mut guard = self
                    .pending_credentials
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let entry = guard.get_mut(&request_id).context(tr!(
                    "pedido de credenciais foi cancelado ou expirou",
                    "credential request was cancelled or expired"
                ))?;
                ensure!(
                    entry.req.status == CredentialStatus::Pending,
                    tr!(
                        "pedido de credenciais não está mais aguardando autorização",
                        "credential request is no longer waiting for authorization"
                    )
                );
                ensure!(
                    now() < entry.req.expires_at,
                    tr!(
                        "pedido de credenciais expirado",
                        "credential request expired"
                    )
                );
                entry.req.status = CredentialStatus::Running;
                (
                    entry.req.clone(),
                    Arc::clone(&entry.cancel),
                    Arc::clone(&entry.expired),
                )
            };

            let remaining = (req.expires_at - current_ts).max(1) as u64;
            Ok((req, cancel, expired, cwd, Duration::from_secs(remaining)))
        })();

        drop(supplied_token);
        let (req, cancel, expired, cwd, timeout) = match validation {
            Ok(tuple) => tuple,
            Err(err) => {
                crate::credentials::zeroize_map(&mut values);
                return Err(err);
            }
        };

        self.emit_credential_event(
            daemon,
            &req.thread_id,
            "credential_updated",
            json!({
                "request_id": req.request_id,
                "thread_id": req.thread_id,
                "status": CredentialStatus::Running,
            }),
        );

        let runtime_dir = daemon.paths.runtime.clone();
        let command = req.command.clone();
        let fields = req.fields.clone();
        let daemon_for_task = Arc::clone(daemon);
        let thread_id = req.thread_id.clone();

        tokio::spawn(async move {
            let status = spawn_blocking(move || {
                let mut secret_dir = match crate::credentials::TempSecretDir::create(&runtime_dir) {
                    Ok(dir) => dir,
                    Err(_) => {
                        crate::credentials::zeroize_map(&mut values);
                        return CredentialStatus::Failed;
                    }
                };
                let mut paths = HashMap::with_capacity(fields.len());
                for field in &fields {
                    let mut raw = values.remove(&field.name).unwrap_or_default();
                    let written = secret_dir.write_field(&raw);
                    crate::credentials::zeroize_string(&mut raw);
                    match written {
                        Ok(path) => {
                            paths.insert(field.name.clone(), path);
                        }
                        Err(_) => {
                            crate::credentials::zeroize_map(&mut values);
                            secret_dir.wipe_and_remove();
                            return CredentialStatus::Failed;
                        }
                    }
                }
                crate::credentials::zeroize_map(&mut values);

                let resolved = match crate::credentials::replace_placeholders(&command, &paths) {
                    Ok(cmd) => cmd,
                    Err(_) => {
                        secret_dir.wipe_and_remove();
                        return CredentialStatus::Failed;
                    }
                };
                let result = crate::credentials::execute_command(
                    &resolved, &cwd, timeout, &cancel, &expired,
                );
                secret_dir.wipe_and_remove();
                result
            })
            .await
            .unwrap_or(CredentialStatus::Failed);

            let finished = {
                let mut guard = daemon_for_task
                    .agents
                    .pending_credentials
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                guard.remove(&request_id).map(|mut entry| {
                    let resp = CredentialResponse {
                        request_id: request_id.clone(),
                        thread_id: thread_id.clone(),
                        status,
                    };
                    if let Some(tx) = entry.reply.take() {
                        let _ = tx.send(resp.clone());
                    }
                    resp
                })
            };
            if let Some(resp) = finished {
                daemon_for_task.agents.emit_credential_event(
                    &daemon_for_task,
                    &thread_id,
                    "credential_resolved",
                    json!({ "response": resp }),
                );
                daemon_for_task
                    .agents
                    .drain_thread_queue(&daemon_for_task, &thread_id);
            }
        });

        Ok(json!({ "status": "running" }))
    }

    pub(super) fn cancel_credentials(&self, daemon: &Arc<Daemon>, request_id: &str) -> Result<()> {
        // Se ainda está Pending (sem processo/arquivos), remove e responde imediatamente.
        // Se já está Running, apenas sinaliza `cancel` para que o runner mate o grupo,
        // apague os arquivos e só então emita `credential_resolved` e responda ao MCP.
        let immediate = {
            let mut guard = self
                .pending_credentials
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match guard.get(request_id) {
                Some(entry) if entry.req.status == CredentialStatus::Running => {
                    entry.cancel.store(true, Ordering::SeqCst);
                    None
                }
                Some(_) => guard.remove(request_id),
                None => None,
            }
        };
        let Some(mut entry) = immediate else {
            return Ok(());
        };
        entry.cancel.store(true, Ordering::SeqCst);
        let resp = CredentialResponse {
            request_id: entry.req.request_id.clone(),
            thread_id: entry.req.thread_id.clone(),
            status: CredentialStatus::Cancelled,
        };
        if let Some(tx) = entry.reply.take() {
            let _ = tx.send(resp.clone());
        }
        self.emit_credential_event(
            daemon,
            &resp.thread_id,
            "credential_resolved",
            json!({ "response": resp }),
        );
        self.drain_thread_queue(daemon, &resp.thread_id);
        Ok(())
    }

    pub(super) fn cancel_thread_credentials(&self, _daemon: &Daemon, thread_id: &str) {
        let immediate: Vec<PendingCredential> = {
            let mut guard = self
                .pending_credentials
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut pending_ids = Vec::new();
            for (k, entry) in guard.iter() {
                if entry.req.thread_id == thread_id {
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

    pub(super) fn queued_prompts(&self, thread_id: Option<&str>) -> Vec<QueuedPrompt> {
        let threads = self.threads.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for (id, session) in threads.iter() {
            if thread_id.is_some_and(|want| want != id) {
                continue;
            }
            let live = session.live();
            out.extend(live.queued_prompts.iter().cloned());
        }
        out
    }

    pub(super) fn dequeue_prompt(&self, thread_id: &str, queue_id: &str) -> Result<()> {
        let Some(session) = self.existing_session(thread_id) else {
            return Ok(());
        };
        let mut live = session.live();
        live.queued_prompts.retain(|item| item.id != queue_id);
        let items: Vec<&QueuedPrompt> = live.queued_prompts.iter().collect();
        session.send(&live, "queue_updated", json!({ "items": items }));
        Ok(())
    }

    pub(super) fn awaiting_user_response(&self, thread_id: &str) -> bool {
        let has_q = self
            .pending_questions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .any(|(req, _)| req.thread_id == thread_id);
        if has_q {
            return true;
        }
        self.awaiting_credentials(thread_id)
    }

    pub(super) fn awaiting_credentials(&self, thread_id: &str) -> bool {
        self.pending_credentials
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .any(|entry| entry.req.thread_id == thread_id)
    }
}
