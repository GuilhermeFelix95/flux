//! A conversa viva com um provedor: processo, turnos e eventos.

use super::*;

/// Como os adaptadores nomeiam a ferramenta de fila num pedido de permissão.
const QUEUE_TOOL_TITLES: [&str; 3] = [
    "flux_queue_message",
    "mcp__flux__flux_queue_message",
    "flux_flux_queue_message",
];

/// Preserva o turno admitido durante o load; só os eventos de replay são descartados.
struct HistoryReplay<'a>(&'a Session, u64);

impl Drop for HistoryReplay<'_> {
    fn drop(&mut self) {
        let mut live = self.0.live();
        if live.loading_history == Some(self.1) {
            live.loading_history = None;
        }
    }
}

impl Session {
    pub(super) fn live(&self) -> MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn send(&self, live: &Live, kind: &str, data: Value) {
        let turn = live.turn.as_ref().map(|t| t.number);
        // Sem assinantes não é erro.
        let _ = self.events.send(json!({
            "thread_id": self.id,
            "workspace_id": self.workspace_id,
            "turn": turn,
            "kind": kind,
            "data": data,
        }));
    }

    fn insert_event(
        &self,
        db: &rusqlite::Connection,
        turn: &Turn,
        kind: &str,
        data: &Value,
    ) -> rusqlite::Result<usize> {
        db.execute(
            "INSERT INTO agent_events (thread_id, turn_id, kind, payload, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![self.id, turn.id, kind, data.to_string(), now()],
        )
    }

    pub(super) fn store(&self, daemon: &Daemon, live: &Live, kind: &str, data: &Value) {
        let Some(turn) = &live.turn else { return };
        if let Err(error) = self.insert_event(&daemon.db(), turn, kind, data) {
            eprintln!("evento do agente: {error:#}");
        }
    }

    pub(super) fn flush(&self, daemon: &Daemon, live: &mut Live) {
        if let Some((kind, text)) = live.chunk.take() {
            self.store(daemon, live, kind, &json!({"text": text}));
        }
    }

    /// Grava o que veio antes, depois o evento, e avisa os clientes.
    pub(super) fn event(&self, daemon: &Daemon, live: &mut Live, kind: &str, data: Value) {
        self.flush(daemon, live);
        self.store(daemon, live, kind, &data);
        self.send(live, kind, data);
    }

    pub(super) fn state(&self, daemon: &Daemon, live: &Live, state: AgentState) {
        let name = state_name(state);
        let saved = daemon.db().execute(
            "UPDATE agent_threads SET state = ?2, updated_at = ?3 WHERE id = ?1",
            params![self.id, name, now()],
        );
        if let Err(error) = saved {
            eprintln!("estado do agente: {error:#}");
        }
        self.send(live, "state", json!({"state": name}));
    }

    pub(super) fn prompt(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        text: String,
        orchestrator_id: Option<String>,
        attachments: Vec<ChatAttachment>,
        include_memory: bool,
        memory_explicit_projects_only: bool,
    ) -> Result<()> {
        self.prompt_tracked(
            daemon,
            text,
            orchestrator_id,
            attachments,
            include_memory,
            memory_explicit_projects_only,
            None,
            None,
        )
        .map(|_| ())
    }

    #[cfg(all(target_os = "linux", feature = "remote-experimental"))]
    pub(super) fn remote_prompt(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        text: String,
    ) -> Result<String> {
        let mut live = self.live();
        ensure!(
            !live.retired
                && live.mode == PermissionMode::Ask
                && live.turn.is_none()
                && live.pending.is_empty()
                && live.queued_prompts.is_empty()
                && !daemon.agents.awaiting_user_response(&self.id),
            "remote prompt requires an idle session in ask mode"
        );
        super::bot_delegation::ensure_available(&daemon.db(), &self.id)?;
        let item = QueuedPrompt {
            id: new_id("qp"),
            thread_id: self.id.clone(),
            text,
            orchestrator_id: None,
            attachments: Vec::new(),
            include_memory: false,
            memory_explicit_projects_only: false,
            created_at: now(),
            status: "awaiting_turn".into(),
        };
        let started = self.start_prompt(daemon, &mut live, item, None, None);
        let Some(turn_id) = live.turn.as_ref().map(|turn| turn.id.clone()) else {
            started?;
            bail!("remote turn missing after admission");
        };
        if let Err(error) = started {
            self.persist_turn_end(
                daemon,
                live,
                &TurnEnd {
                    status: "error".into(),
                    error: Some(error.to_string()),
                    checkpoint: None,
                    finished_at: now(),
                },
            )?;
        }
        Ok(turn_id)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn prompt_tracked(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        text: String,
        orchestrator_id: Option<String>,
        attachments: Vec<ChatAttachment>,
        include_memory: bool,
        memory_explicit_projects_only: bool,
        run_id: Option<&str>,
        delegation_id: Option<&str>,
    ) -> Result<Option<String>> {
        validate_attachments(&attachments)?;
        ensure!(
            !text.trim().is_empty() || !attachments.is_empty(),
            "mensagem vazia"
        );
        let mut live = self.live();
        ensure!(!live.retired, tr!("sessão substituída", "session replaced"));
        {
            let db = daemon.db();
            if let Some(id) = delegation_id {
                let reserved: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM bot_delegations WHERE id = ?1 AND target_thread_id = ?2 AND status = 'running' AND turn_id IS NULL)",params![id,self.id],|r|r.get(0))?;
                ensure!(reserved, "Repasse não reservado / handoff not reserved");
            } else {
                super::bot_delegation::ensure_available(&db, &self.id)?;
            }
        }
        let queue_status = if !live.pending.is_empty() {
            Some("awaiting_approval")
        } else if daemon.agents.awaiting_user_response(&self.id) {
            Some("awaiting_response")
        } else if live.turn.is_some() {
            Some("awaiting_turn")
        } else {
            None
        };
        ensure!(
            (run_id.is_none() && delegation_id.is_none())
                || (queue_status.is_none() && live.queued_prompts.is_empty()),
            "Bot ocupado; rotina não enfileirada / bot is busy"
        );
        if run_id.is_some() || delegation_id.is_some() {
            let workspace: String = daemon.db().query_row(
                "SELECT workspace_id FROM agent_threads WHERE id = ?1",
                [&self.id],
                |r| r.get(0),
            )?;
            ensure!(
                workspace == self.workspace_id,
                "Projeto mudou; execute a rotina novamente / project changed"
            );
        }
        let mut item = QueuedPrompt {
            id: new_id("qp"),
            thread_id: self.id.clone(),
            text,
            orchestrator_id,
            attachments,
            include_memory,
            memory_explicit_projects_only,
            created_at: now(),
            status: queue_status.unwrap_or("awaiting_turn").into(),
        };
        if queue_status.is_some() || !live.queued_prompts.is_empty() {
            // Turno em curso: o agente recebe agora e decide quando tratar.
            if live.turn.is_some() && self.steer(daemon, &mut live, &item) {
                item.status = steer::SENDING.into();
            }
            live.queued_prompts.push_back(item);
            let items: Vec<&QueuedPrompt> = live.queued_prompts.iter().collect();
            self.send(&live, "queue_updated", json!({ "items": items }));
            drop(live);
            if queue_status.is_none() {
                self.drain_queue(daemon);
            }
            return Ok(None);
        }
        self.start_prompt(daemon, &mut live, item, run_id, delegation_id)?;
        Ok(live.turn.as_ref().map(|turn| turn.id.clone()))
    }

    /// Inicia um turno já admitido, sem soltar o lock entre fila, reserva e início.
    fn start_prompt(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        live: &mut Live,
        item: QueuedPrompt,
        run_id: Option<&str>,
        delegation_id: Option<&str>,
    ) -> Result<()> {
        let QueuedPrompt {
            text,
            orchestrator_id,
            attachments,
            ..
        } = &item;
        if let Some(child) = daemon.agents.child(&self.id)
            && let Some(notice) = daemon
                .agents
                .recover_child_worktree(daemon, &self.id, &child)?
        {
            live.pending_notices.push(notice);
        }
        if live.commands.is_none() {
            self.start(daemon, live, None)?;
        }
        let fresh_session = live.handoff_pending;
        // Antes de travar o banco: a descoberta de plugins também o consulta.
        let plugin_instructions = daemon.plugins.agent_instructions(daemon);
        let (turn, wire_prompt) = {
            let db = daemon.db();
            let ws_record = workspace::find(&db, &self.workspace_id).ok();
            let ws_root = ws_record.as_ref().map(|ws| PathBuf::from(&ws.path));
            let known_cmds: Vec<String> = live
                .available_commands
                .iter()
                .map(|c| c.name.clone())
                .chain(
                    discover_skills(ws_root.as_deref())
                        .into_iter()
                        .map(|s| s.name),
                )
                .collect();
            let mentioned_project_ids: Vec<String> = flux_protocol::project_mentions(text)
                .into_iter()
                .map(|(_, m)| m.id)
                .collect();
            let with_projects = flux_protocol::expand_project_mentions_with(
                &flux_protocol::expand_plugin_mentions(text),
                |pid| {
                    db.query_row(
                        "SELECT name, root_path FROM projects WHERE id = ?1",
                        [pid],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .ok()
                },
            );
            let translated = translate_at_command(&with_projects, &known_cmds);
            let plugins_dir = plugins_dir_from_config(&daemon.paths.config);
            let orch_dir = crate::orchestrator::orchestrators_dir(&daemon.paths.config);
            let expanded = expand_flux_commands(&translated, &plugins_dir);
            let expanded = expand_flux_orchestration(&expanded, &orch_dir);
            // Bots usam o navegador do Flux sem o usuário precisar citar `@flux-browser`.
            let is_bot = load_pref(&db, "global_assistant_thread").as_deref() == Some(&self.id)
                || db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM agent_bots WHERE thread_id = ?1)",
                    [&self.id],
                    |row| row.get(0),
                )?;
            let expanded = if is_bot && browser_neo(&db, &self.id) {
                expand_neo_browser(&expanded)
            } else if is_bot || asks_flux_browser(text) {
                expand_flux_browser(
                    &expanded,
                    flux_protocol::browser_mention(text).flatten(),
                    &resolve_flux_binary(),
                    &daemon.browser_status(),
                    is_bot && !browser_access(&db, &self.id),
                )
            } else {
                expanded
            };
            let known_providers: Vec<String> =
                providers(daemon).into_iter().map(|p| p.id).collect();
            let model_mentions = extract_model_mentions(text, &known_providers);
            let mut with_orchestration = if model_mentions.is_empty() {
                expanded
            } else {
                let targets: Vec<String> = model_mentions
                    .iter()
                    .map(|(p, m)| {
                        if m.is_empty() {
                            format!("@{p}")
                        } else {
                            format!("@{p}/{m}")
                        }
                    })
                    .collect();
                format!(
                    "{expanded}\n\n\
                     <flux_orchestration_hint>\n\
                     O usuário mencionou os seguintes modelos para orquestração: {}.\n\
                     Use `flux_orchestrator_capabilities` para confirmar os IDs e `flux_delegate_task` para delegar tarefas exatamente para esses provedores/modelos/efforts conforme solicitado.\n\
                     </flux_orchestration_hint>",
                    targets.join(", ")
                )
            };
            if let Some(oid) = orchestrator_id.as_deref().filter(|s| !s.trim().is_empty())
                && let Some(spec) = crate::orchestrator::load_all(&orch_dir)
                    .into_iter()
                    .find(|s| s.id == oid && s.error.is_none())
            {
                let contract = crate::orchestrator::build_routing_contract(&spec);
                with_orchestration = format!("{with_orchestration}\n\n{contract}");
            }
            if load_pref(&db, "global_assistant_thread").as_deref() == Some(&self.id) {
                with_orchestration.push_str(
                    "\n\nVocê é o Flux Bot. Quando o usuário pedir explicitamente para criar um bot persistente, use flux_create_bot com o nome e as instruções do pedido. A criação abre uma conversa própria na barra lateral. Passe project_id a flux_create_bot para vincular um bot ao projeto mencionado. Para executar trabalho no projeto explicitamente mencionado, use flux_delegate_task com project_id, usando somente o identificador resolvido pelo Flux. O diretório desta conversa é apenas o workspace hospedeiro. A criação não agenda tarefas nem altera permissões. Pergunte se faltarem instruções essenciais e só confirme a criação se a ferramenta retornar sucesso.",
                );
            }
            if let Some(profile) = super::bots::load(&db, &self.id)? {
                with_orchestration.push_str(&super::bots::prompt_block(&profile)?);
                with_orchestration.push_str(&super::bot_work::skill_block(&db, &self.id)?);
                with_orchestration.push_str("\nQuando o usuário pedir para salvar uma tarefa como skill, use flux_bot_save_skill. A skill ficará pendente até o usuário ativar na página do bot.\n");
                if delegation_id.is_none() {
                    with_orchestration.push_str("Se o usuário pedir para repassar uma tarefa a outro bot persistente, use flux_propose_bot_handoff. Sem argumentos, a ferramenta lista os destinatários compatíveis. Na proposta, envie só a tarefa necessária, sem segredos. Informe que ela precisa de aprovação em Trabalho do bot; não afirme que foi executada.\n");
                }
            }
            for (plugin_id, instructions) in plugin_instructions {
                let instructions = instructions.replace("</flux_plugin_instructions>", "");
                with_orchestration.push_str(&format!(
                    "\n\n<flux_plugin_instructions plugin=\"{plugin_id}\">\nInstruções de um plugin que o usuário ligou. Valem junto com as permissões aplicáveis a cada ação.\n{instructions}\n</flux_plugin_instructions>"
                ));
            }
            if item.include_memory {
                let mut mem_projects = Vec::new();
                if !item.memory_explicit_projects_only
                    && let Some(ws) = ws_record.as_ref()
                {
                    mem_projects.push(ws.project_id.clone());
                }
                mem_projects.extend(mentioned_project_ids);
                if let Some(mem_block) = crate::memory::build_prompt_context(&db, &mem_projects) {
                    with_orchestration = format!("{with_orchestration}\n\n{mem_block}");
                }
            }
            if !attachments.is_empty() {
                let block = format_attachments_block(attachments);
                with_orchestration = if with_orchestration.trim().is_empty() {
                    block
                } else {
                    format!("{with_orchestration}\n\n{block}")
                };
            }
            let handoff = if live.handoff_pending {
                let mut q = db.prepare(
                    "SELECT turn_number, user_prompt, assistant_text FROM agent_turns
                     WHERE thread_id = ?1 AND turn_number >=
                     (SELECT context_from FROM agent_threads WHERE id = ?1)
                     ORDER BY turn_number",
                )?;
                let past: Vec<(u32, String, String)> = q
                    .query_map([&self.id], |row| {
                        let raw: String = row.get(1)?;
                        let expanded_proj = flux_protocol::expand_project_mentions_with(
                            &flux_protocol::expand_plugin_mentions(&raw),
                            |pid| {
                                db.query_row(
                                    "SELECT name, root_path FROM projects WHERE id = ?1",
                                    [pid],
                                    |r| Ok((r.get(0)?, r.get(1)?)),
                                )
                                .ok()
                            },
                        );
                        Ok((
                            row.get(0)?,
                            expanded_proj,
                            row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        ))
                    })?
                    .collect::<rusqlite::Result<_>>()?;
                build_handoff(&past, &with_orchestration, HANDOFF_CHAR_BUDGET)
            } else {
                with_orchestration
            };
            let number: u32 = db.query_row(
                "SELECT COALESCE(MAX(turn_number), 0) + 1 FROM agent_turns WHERE thread_id = ?1",
                [&self.id],
                |row| row.get(0),
            )?;
            let id = new_id("turn");
            let tx = db.unchecked_transaction()?;
            tx.execute(
                "INSERT INTO agent_turns (id, thread_id, turn_number, user_prompt, status, started_at, provider_id)
                 SELECT ?1, id, ?3, ?4, 'running', ?5, provider_id FROM agent_threads WHERE id = ?2",
                params![id, self.id, number, text, now()],
            )?;
            if let Some(run_id) = run_id {
                tx.execute("UPDATE bot_runs SET turn_id = ?2 WHERE id = ?1 AND thread_id = ?3 AND status = 'running'", params![run_id, id, self.id])?;
            }
            if let Some(delegation_id) = delegation_id {
                ensure!(tx.execute(
                    "UPDATE bot_delegations SET turn_id = ?2 WHERE id = ?1 AND target_thread_id = ?3
                     AND status = 'running' AND turn_id IS NULL",
                    params![delegation_id, id, self.id],
                )? == 1, "Repasse não reservado / handoff not reserved");
            }
            if number == 1 {
                let labeled = flux_protocol::label_project_mentions_with(
                    &flux_protocol::label_plugin_mentions(text),
                    |pid| {
                        tx.query_row("SELECT name FROM projects WHERE id = ?1", [pid], |r| {
                            r.get::<_, String>(0)
                        })
                        .ok()
                    },
                );
                let title_source = if text.trim().is_empty() {
                    attachments
                        .first()
                        .map(|a| a.label.as_str())
                        .unwrap_or("Anexo")
                } else {
                    labeled.lines().next().unwrap_or_default()
                };
                let title: String = title_source.chars().take(60).collect();
                // Bot já nasce com nome: o primeiro pedido não o substitui.
                tx.execute(
                    "UPDATE blocks SET title = ?2 WHERE id =
                     (SELECT block_id FROM agent_threads WHERE id = ?1
                      AND id NOT IN (SELECT thread_id FROM agent_bots))",
                    params![self.id, title],
                )?;
            }
            tx.commit()?;
            (
                Turn {
                    id,
                    number,
                    answer: String::new(),
                    bot_delegation: delegation_id.is_some(),
                    finishing: false,
                },
                handoff,
            )
        };
        live.handoff_pending = false;
        live.turn = Some(turn);
        live.steered.clear();
        live.ceiling_hit = false;
        if fresh_session {
            self.mark_context_reset(daemon, live);
        }
        self.send(
            live,
            "turn_started",
            json!({"prompt": text, "started_at": now()}),
        );
        let notices = std::mem::take(&mut live.pending_notices);
        for message in notices {
            self.event(daemon, live, "notice", json!({"message": message}));
        }
        if !attachments.is_empty() {
            self.event(
                daemon,
                live,
                "attachments",
                json!({"attachments": attachments}),
            );
        }
        self.state(daemon, live, AgentState::Working);
        let sender = live
            .commands
            .as_ref()
            .context(tr!("agente encerrado", "agent stopped"))?;
        let result = sender
            .try_send(Command::Prompt {
                text: wire_prompt,
                attachments: attachments.clone(),
            })
            .context(tr!("agente sem resposta", "agent not responding"));
        live.last_prompt = delegation_id.is_none().then_some(item);
        result
    }

    pub(super) fn cancel(&self, daemon: &Daemon) {
        let mut live = self.live();
        // Pedidos pendentes são respondidos como cancelados.
        live.pending.clear();
        // Cancelado pelo usuário: um erro daqui não aciona a reserva.
        live.last_prompt = None;
        if let Some(sender) = &live.commands {
            let _ = sender.try_send(Command::Cancel);
        }
        if live.turn.is_some() {
            self.state(daemon, &live, AgentState::Working);
        }
    }

    pub(super) fn set_mode(&self, daemon: &Daemon, mode: PermissionMode) -> Result<()> {
        let mut live = self.live();
        self.update_mode(daemon, &mut live, mode, true)
    }

    pub(super) fn update_mode(
        &self,
        daemon: &Daemon,
        live: &mut Live,
        mode: PermissionMode,
        remember_default: bool,
    ) -> Result<()> {
        ensure!(!live.retired, tr!("sessão substituída", "session replaced"));
        let db = daemon.db();
        super::bot_delegation::ensure_available(&db, &self.id)?;
        ensure!(
            db.execute(
                "UPDATE agent_threads SET permission_mode = ?2 WHERE id = ?1",
                params![self.id, mode.as_str()],
            )? == 1,
            "thread unavailable"
        );
        if remember_default {
            save_pref(&db, "default_permission_mode", mode.as_str());
        }
        live.mode = mode;
        live.allowed.clear();
        self.send(live, "mode", json!({"mode": mode.as_str()}));
        Ok(())
    }

    pub(super) fn ensure_mobile_config_idle(&self, daemon: &Daemon, live: &Live) -> Result<()> {
        super::bot_delegation::ensure_available(&daemon.db(), &self.id)?;
        ensure!(
            !live.retired
                && live.turn.is_none()
                && live.pending.is_empty()
                && live.queued_prompts.is_empty()
                && !daemon.agents.awaiting_user_response(&self.id)
                && !daemon.agents.awaiting_worktree_approval(&self.id)
                && live.mobile_config_update != MobileConfigUpdate::Applying,
            "chat busy"
        );
        Ok(())
    }

    /// Troca o provedor na mesma thread e prepara o context handoff (estilo T3 Code).
    pub(super) fn set_provider(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        provider_id: String,
        initial_config: Option<(String, String)>,
    ) -> Result<()> {
        self.change_provider(daemon, provider_id, initial_config, true)
    }

    pub(super) fn change_provider(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        provider_id: String,
        initial_config: Option<(String, String)>,
        remember_default: bool,
    ) -> Result<()> {
        ensure!(
            daemon.agents.child(&self.id).is_none(),
            tr!(
                "o provedor da conversa de um subagente é fixo",
                "a subagent chat has a fixed provider"
            )
        );
        let provider = providers(daemon)
            .into_iter()
            .find(|p| p.id == provider_id)
            .with_context(|| format!("provedor desconhecido: {provider_id}"))?;
        ensure!(
            provider.available,
            trf!(
                "CLI {} não encontrada no PATH. Configure em config.toml.",
                "CLI {} not found in PATH. Configure it in config.toml.",
                provider.command.join(" ")
            )
        );
        let mut live = self.live();
        super::bot_delegation::ensure_available(&daemon.db(), &self.id)?;
        ensure!(!live.retired, "thread unavailable");
        ensure!(
            live.turn.is_none(),
            tr!(
                "o agente ainda está trabalhando",
                "the agent is still working"
            )
        );
        if !remember_default {
            self.ensure_mobile_config_idle(daemon, &live)?;
        }
        let (current, has_turns): (String, bool) = {
            let db = daemon.db();
            let current: String = db.query_row(
                "SELECT provider_id FROM agent_threads WHERE id = ?1",
                [&self.id],
                |row| row.get(0),
            )?;
            let count: i64 = db.query_row(
                "SELECT COUNT(*) FROM agent_turns WHERE thread_id = ?1",
                [&self.id],
                |row| row.get(0),
            )?;
            (current, count > 0)
        };
        if current == provider_id {
            if let Some((config_id, value)) = initial_config {
                drop(live);
                return self.set_config(daemon, config_id, value);
            }
            return Ok(());
        }
        if remember_default {
            let db = daemon.db();
            save_pref(&db, "default_provider", &provider_id);
            if let Some((ref cid, ref val)) = initial_config {
                save_provider_config(&db, &provider_id, cid, val);
                db.execute(
                    "DELETE FROM agent_thread_config WHERE thread_id = ?1 AND provider_id = ?2
                     AND config_id = ?3",
                    params![self.id, provider_id, cid],
                )?;
            }
        }
        live.handoff_pending = has_turns;
        self.switch(daemon, &mut live, &provider_id, initial_config, None)
    }

    /// Começa outra conversa na mesma thread: o agente não recebe o que veio antes.
    pub(super) fn new_session(&self, daemon: &Arc<Daemon>) -> Result<Value> {
        let mut live = self.live();
        super::bot_delegation::ensure_available(&daemon.db(), &self.id)?;
        ensure!(
            live.turn.is_none()
                && live.pending.is_empty()
                && live.queued_prompts.is_empty()
                && !daemon.agents.awaiting_user_response(&self.id),
            tr!(
                "espere o agente terminar antes de começar outra conversa",
                "wait for the agent to finish before starting another chat"
            )
        );
        let from: u32 = {
            let db = daemon.db();
            let from = db.query_row(
                "SELECT COALESCE(MAX(turn_number), 0) + 1 FROM agent_turns WHERE thread_id = ?1",
                [&self.id],
                |row| row.get(0),
            )?;
            db.execute(
                "UPDATE agent_threads SET context_from = ?2, acp_session_id = NULL,
                 updated_at = ?3 WHERE id = ?1",
                params![self.id, from, now()],
            )?;
            from
        };
        // O próximo pedido abre um processo novo, sem sessão para retomar.
        live.generation += 1;
        live.commands = None;
        live.allowed.clear();
        live.last_prompt = None;
        (live.context_used, live.context_size) = (0, 0);
        live.handoff_pending = false;
        live.replay_history = false;
        Ok(json!({ "context_from": from }))
    }

    /// Apaga o turno e os seguintes; o próximo pedido leva ao agente só o que sobrou.
    pub(super) fn rewind(
        &self,
        daemon: &Daemon,
        turn: u32,
        files: Option<(&Path, u32)>,
    ) -> Result<()> {
        let mut live = self.live();
        super::bot_delegation::ensure_available(&daemon.db(), &self.id)?;
        ensure!(
            live.turn.is_none()
                && live.pending.is_empty()
                && live.queued_prompts.is_empty()
                && !daemon.agents.awaiting_user_response(&self.id),
            tr!(
                "espere o agente terminar antes de voltar a conversa",
                "wait for the agent to finish before rewinding the chat"
            )
        );
        // Primeiro os arquivos: se falhar, a conversa fica como está.
        if let Some((root, before)) = files {
            git::rollback(root, &daemon.paths.runtime, &self.id, before)?;
        }
        let kept: i64 = {
            let db = daemon.db();
            db.execute(
                "DELETE FROM agent_events WHERE turn_id IN
                 (SELECT id FROM agent_turns WHERE thread_id = ?1 AND turn_number >= ?2)",
                params![self.id, turn],
            )?;
            db.execute(
                "DELETE FROM agent_turns WHERE thread_id = ?1 AND turn_number >= ?2",
                params![self.id, turn],
            )?;
            db.execute(
                "UPDATE agent_threads SET context_from = MIN(context_from, ?2),
                 acp_session_id = NULL, updated_at = ?3 WHERE id = ?1",
                params![self.id, turn, now()],
            )?;
            db.query_row(
                "SELECT COUNT(*) FROM agent_turns t JOIN agent_threads a ON a.id = t.thread_id
                 WHERE t.thread_id = ?1 AND t.turn_number >= a.context_from",
                [&self.id],
                |row| row.get(0),
            )?
        };
        // A sessão do agente ainda lembra o que foi apagado: o próximo pedido abre outra.
        live.mobile_history_revision = new_id("history");
        live.generation += 1;
        live.commands = None;
        live.allowed.clear();
        live.last_prompt = None;
        (live.context_used, live.context_size) = (0, 0);
        live.handoff_pending = kept > 0;
        live.replay_history = false;
        Ok(())
    }

    /// Encerra o processo atual e abre o do novo provedor; o próximo turno leva o histórico.
    pub(super) fn switch(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        live: &mut Live,
        provider_id: &str,
        initial_config: Option<(String, String)>,
        pinned_model: Option<&str>,
    ) -> Result<()> {
        daemon.db().execute(
            "UPDATE agent_threads SET provider_id = ?2, model = ?3, acp_session_id = NULL,
             updated_at = ?4 WHERE id = ?1",
            params![self.id, provider_id, pinned_model, now()],
        )?;
        let mut cached = daemon
            .agents
            .catalog_snapshot(daemon)
            .remove(provider_id)
            .unwrap_or_default();
        if let Some((ref cid, ref val)) = initial_config
            && let Some(opt) = cached.iter_mut().find(|o| o.id == *cid)
        {
            opt.current = val.clone();
        }
        // Invalida callbacks do processo anterior via `generation` e inicia o novo.
        live.commands = None;
        live.allowed.clear();
        live.config_options = cached.clone();
        live.mobile_config_update = MobileConfigUpdate::Idle;
        live.available_commands.clear();
        (live.context_used, live.context_size) = (0, 0);
        live.expected_model = None;
        // `replay_history` não vale para o novo provedor: o handoff já leva o histórico.
        live.replay_history = false;
        self.send(live, "provider", json!({"provider_id": provider_id}));
        if !cached.is_empty() {
            self.send(live, "config_options", json!({"options": cached}));
        }
        self.start(daemon, live, initial_config)
    }

    pub(super) fn set_config(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        config_id: String,
        value: String,
    ) -> Result<()> {
        let mut live = self.live();
        super::bot_delegation::ensure_available(&daemon.db(), &self.id)?;
        ensure!(
            live.mobile_config_update != MobileConfigUpdate::Applying,
            "a configuration change is already pending"
        );
        if config_id == "model" {
            daemon.db().execute(
                "UPDATE agent_threads SET model = NULL WHERE id = ?1",
                [&self.id],
            )?;
            live.expected_model = None;
        }
        let child = daemon.agents.child(&self.id);
        if let Some(child) = &child {
            ensure!(
                !child.working,
                tr!(
                    "aguarde o subagente terminar a tarefa",
                    "wait for the subagent to finish the task"
                )
            );
            daemon
                .agents
                .set_child_config(daemon, &self.id, &config_id, &value);
        } else {
            let db = daemon.db();
            if let Ok(provider_id) = db.query_row(
                "SELECT provider_id FROM agent_threads WHERE id = ?1",
                [&self.id],
                |row| row.get::<_, String>(0),
            ) {
                save_provider_config(&db, &provider_id, &config_id, &value);
                db.execute(
                    "DELETE FROM agent_thread_config WHERE thread_id = ?1 AND provider_id = ?2
                     AND config_id = ?3",
                    params![self.id, provider_id, config_id],
                )?;
            }
        }
        if live.commands.is_none() {
            self.start(daemon, &mut live, None)?;
        }
        if let Some(opt) = live.config_options.iter_mut().find(|o| o.id == config_id) {
            opt.current = value.clone();
            let options = live.config_options.clone();
            self.send(&live, "config_options", json!({"options": options}));
        }
        let sender = live
            .commands
            .as_ref()
            .context(tr!("agente encerrado", "agent stopped"))?;
        sender
            .try_send(Command::SetConfig {
                config_id,
                value,
                thread_scoped: false,
            })
            .context(tr!("agente sem resposta", "agent not responding"))
    }

    pub(super) fn set_config_options(
        &self,
        daemon: &Daemon,
        generation: u64,
        provider_id: &str,
        options: Option<Vec<SessionConfigOption>>,
    ) {
        let parsed = options.map(extract_config_options);
        if let Some(parsed) = &parsed {
            daemon.agents.cache_options(daemon, provider_id, parsed);
        }
        let mut live = self.live();
        if live.generation != generation {
            return;
        }
        if let Some(parsed) = parsed {
            live.options_ready = Some(true);
            live.config_options = parsed.clone();
            self.send(&live, "config_options", json!({"options": parsed}));
        } else {
            live.options_ready.get_or_insert(false);
        }
    }

    pub(super) fn ask(
        &self,
        daemon: &Daemon,
        request: &RequestPermissionRequest,
        root: &Path,
        generation: u64,
    ) -> Decision {
        let fields = &request.tool_call.fields;
        let kind = fields.kind.unwrap_or_default();
        let title = fields.title.clone().unwrap_or_default();
        let paths: Vec<PathBuf> = fields
            .locations
            .iter()
            .flatten()
            .map(|location| location.path.clone())
            .collect();
        let key = format!("{kind:?}:{title}");
        let mut live = self.live();
        if live.retired
            || live.generation != generation
            || live.loading_history == Some(generation)
            || live.capture.is_some()
        {
            let (reply, answer) = oneshot::channel();
            let _ = reply.send(false);
            return Decision::Wait(answer);
        }
        // Guardar uma mensagem na fila não mexe em nada do usuário: não pede aprovação.
        if kind != ToolKind::Execute && QUEUE_TOOL_TITLES.contains(&title.as_str()) {
            return Decision::Allow;
        }
        let delegated = live.turn.as_ref().is_some_and(|t| t.bot_delegation);
        if (!delegated && live.allowed.contains(&key)) || automatic(live.mode, kind, &paths, root) {
            return Decision::Allow;
        }
        let (reply, answer) = oneshot::channel();
        live.next_request += 1;
        let request_id = live.next_request;
        let mut view = serde_json::to_value(&request.tool_call).unwrap_or_default();
        view["request_id"] = json!(request_id);
        live.pending.insert(
            request_id,
            Pending {
                #[cfg(target_os = "linux")]
                mobile_id: new_id("perm"),
                view: view.clone(),
                key,
                reply,
            },
        );
        self.event(daemon, &mut live, "permission_requested", view);
        self.state(daemon, &live, AgentState::WaitingApproval);
        Decision::Wait(answer)
    }

    pub(super) fn resolve(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        request_id: u64,
        answer: Answer,
    ) -> Result<()> {
        self.resolve_matching(daemon, |_| Some(request_id), answer, false)
    }

    pub(super) fn resolve_matching(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        find_request: impl FnOnce(&Live) -> Option<u64>,
        answer: Answer,
        allow_all: bool,
    ) -> Result<()> {
        let should_drain = {
            let mut live = self.live();
            let request_id = find_request(&live)
                .filter(|id| live.pending.contains_key(id))
                .context(tr!(
                    "pedido de permissão já resolvido",
                    "permission request already resolved"
                ))?;
            if allow_all {
                self.update_mode(daemon, &mut live, PermissionMode::Autonomous, false)?;
            }
            let pending = live
                .pending
                .remove(&request_id)
                .expect("pending under session lock");
            if answer == Answer::ApproveSession
                && !live.turn.as_ref().is_some_and(|t| t.bot_delegation)
            {
                live.allowed.insert(pending.key);
            }
            let allow = answer != Answer::Deny;
            let _ = pending.reply.send(allow);
            let data = json!({"request_id": request_id, "allowed": allow});
            self.event(daemon, &mut live, "permission_resolved", data);
            if live.pending.is_empty() {
                self.state(daemon, &live, AgentState::Working);
                live.turn.is_none()
            } else {
                false
            }
        };
        if should_drain {
            self.drain_queue(daemon);
        }
        Ok(())
    }

    pub(super) fn update(
        &self,
        daemon: &Daemon,
        generation: u64,
        provider_id: &str,
        update: SessionUpdate,
    ) {
        if let SessionUpdate::ConfigOptionUpdate(cfg) = update {
            self.set_config_options(daemon, generation, provider_id, Some(cfg.config_options));
            return;
        }
        if let SessionUpdate::AvailableCommandsUpdate(avail) = update {
            let commands: Vec<ChatCommand> = avail
                .available_commands
                .into_iter()
                .map(|c| ChatCommand {
                    name: c.name.trim_start_matches('/').to_owned(),
                    description: c.description,
                    source: "agent".into(),
                })
                .filter(|c| !c.name.is_empty())
                .collect();
            let mut live = self.live();
            if live.generation == generation {
                live.available_commands = commands.clone();
                self.send(&live, "commands", json!({"commands": commands}));
            }
            return;
        }
        if let SessionUpdate::UsageUpdate(usage) = update {
            let cost = usage.cost.map(|c| c.amount);
            daemon
                .agents
                .record_usage(provider_id, usage.used, usage.size, cost);
            let mut live = self.live();
            if live.generation == generation {
                // Uso caindo à metade é compactação: os blocos podem ter saído do resumo.
                if usage.used < live.context_used / 2 {
                    live.delivered.clear();
                }
                live.context_used = usage.used;
                // A janela exibida e persistida é aquela em que a compactação acontece.
                let size = usage.size.min(live.window_cap.unwrap_or(u64::MAX));
                live.context_size = size;
                live.context_cost_usd = cost;
                self.send(
                    &live,
                    "usage",
                    json!({
                        "used": usage.used,
                        "size": size,
                        "cost_usd": cost,
                    }),
                );
                let ceiling = context::limit(usage.size);
                if live.subagent
                    && live.turn.is_some()
                    && live.loading_history != Some(generation)
                    && live.capture.is_none()
                    && !live.ceiling_hit
                    && usage.used >= ceiling
                {
                    live.ceiling_hit = true;
                    let notify = Arc::clone(&live.usage_notify);
                    self.event(
                        daemon,
                        &mut live,
                        "notice",
                        json!({
                            "message": trf!("Teto rígido de contexto atingido ({} de {} tokens); \
                                 o turno atual será interrompido.", "Hard context cap reached ({} of {} tokens); the current turn will be interrupted.",
                                usage.used, ceiling
                            )
                        }),
                    );
                    notify.notify_one();
                }
            }
            return;
        }
        let mut live = self.live();
        if live.retired
            || live.generation != generation
            || live.loading_history == Some(generation)
            || live.turn.as_ref().is_none_or(|t| t.finishing)
        {
            return;
        }
        if let Some(captured) = &mut live.capture {
            if let SessionUpdate::AgentMessageChunk(chunk) = &update
                && let ContentBlock::Text(text) = &chunk.content
            {
                captured.push_str(&text.text);
            }
            return;
        }
        let chunk = match &update {
            SessionUpdate::AgentMessageChunk(chunk) => Some(("message", &chunk.content)),
            SessionUpdate::AgentThoughtChunk(chunk) => Some(("thought", &chunk.content)),
            _ => None,
        };
        if let Some((kind, content)) = chunk {
            if kind == "message"
                && let ContentBlock::Image(image) = content
            {
                // Keep inline ACP images as their own event. URI is deliberately
                // ignored: only bounded, supplied raster bytes may reach mobile.
                if matches!(
                    image.mime_type.as_str(),
                    "image/png" | "image/jpeg" | "image/webp" | "image/gif"
                ) && image.data.len() <= (MAX_CHAT_ATTACHMENT_BYTES as usize).div_ceil(3) * 4
                    && live.turn.as_ref().is_some_and(|turn| daemon.db().query_row(
                        "SELECT count(*) FROM agent_events WHERE thread_id=?1 AND turn_id=?2 AND kind='image'",
                        params![self.id,turn.id], |row| row.get::<_,u32>(0)
                    ).is_ok_and(|count| count < MAX_CHAT_ATTACHMENTS as u32))
                {
                    self.flush(daemon, &mut live);
                    self.event(
                        daemon,
                        &mut live,
                        "image",
                        json!({"data": image.data, "mime_type": image.mime_type}),
                    );
                }
                return;
            }
            let ContentBlock::Text(text) = content else {
                return;
            };
            if live.chunk.as_ref().is_some_and(|(open, _)| *open != kind) {
                self.flush(daemon, &mut live);
            }
            let open = live.chunk.get_or_insert((kind, String::new()));
            let shown = friendly_agent_text(&text.text);
            open.1.push_str(shown);
            if kind == "message"
                && let Some(turn) = &mut live.turn
            {
                turn.answer.push_str(shown);
            }
            return self.send(&live, kind, json!({"text": shown}));
        }
        let kind = match &update {
            SessionUpdate::ToolCall(_) => "tool_call",
            SessionUpdate::ToolCallUpdate(_) => "tool_call_update",
            SessionUpdate::Plan(_) => "plan",
            _ => return,
        };
        let mut data = serde_json::to_value(&update).unwrap_or_default();
        if let Some(fields) = data.as_object_mut() {
            fields.remove("sessionUpdate");
        }
        self.event(daemon, &mut live, kind, data);
    }

    pub(super) fn finish(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        status: &str,
        error: Option<String>,
        checkpoint: Option<String>,
    ) -> bool {
        let mut live = self.live();
        let Some(turn) = live.turn.as_mut() else {
            return false;
        };
        if turn.finishing {
            return false;
        }
        let delegated = turn.bot_delegation;
        turn.finishing = delegated;
        let turn_id = turn.id.clone();
        let end = TurnEnd {
            status: status.into(),
            error,
            checkpoint,
            finished_at: now(),
        };
        if let Err(error) = self.persist_turn_end(daemon, live, &end) {
            let message = trf!(
                "Falha ao salvar o fim do turno: {error:#}",
                "Could not save turn completion: {error:#}"
            );
            eprintln!("{message}");
            if delegated {
                let session = self.clone();
                let daemon = daemon.clone();
                super::bot_delegation::retry_persistence(move || {
                    let live = session.live();
                    if !live
                        .turn
                        .as_ref()
                        .is_some_and(|t| t.id == turn_id && t.finishing)
                    {
                        return Ok(());
                    }
                    session.persist_turn_end(&daemon, live, &end)?;
                    if end.status == "completed" {
                        session.drain_queue(&daemon);
                    }
                    Ok(())
                });
            } else {
                self.event(
                    daemon,
                    &mut self.live(),
                    "error",
                    json!({"message": message}),
                );
            }
            return false;
        }
        true
    }

    fn persist_turn_end(
        &self,
        daemon: &Daemon,
        mut live: std::sync::MutexGuard<'_, Live>,
        end: &TurnEnd,
    ) -> Result<()> {
        let TurnEnd {
            status,
            error,
            checkpoint,
            finished_at,
        } = end;
        let status = status.as_str();
        live.pending.clear();
        let turn = live.turn.as_ref().context("missing terminal turn")?;
        let error_event = error.as_ref().map(|error| json!({"message": error}));
        {
            let db = daemon.db();
            let tx = db.unchecked_transaction()?;
            tx.execute(
                "UPDATE agent_turns SET status = ?2, assistant_text = ?3, checkpoint_ref = ?4,
                 finished_at = ?5 WHERE id = ?1",
                params![turn.id, status, turn.answer, checkpoint, finished_at],
            )?;
            if turn.bot_delegation {
                ensure!(tx.execute(
                    "UPDATE bot_delegations SET status = ?2, error = ?3, output = substr(?4, 1, 16000)
                     WHERE turn_id = ?1 AND status = 'running'",
                    params![turn.id, status, error, turn.answer],
                )? == 1, "Repasse não reservado / handoff not reserved");
            }
            tx.execute(
                "UPDATE bot_runs SET status = ?2, error = ?3 WHERE turn_id = ?1 AND status = 'running'",
                params![turn.id, status, error],
            )?;
            // O chat lê agent_events, não só assistant_text. A última parte e o
            // erro terminal pertencem ao mesmo commit; preserve o buffer em caso de retry.
            if let Some((kind, text)) = &live.chunk {
                self.insert_event(&tx, turn, kind, &json!({"text": text}))?;
            }
            if let Some(event) = &error_event {
                self.insert_event(&tx, turn, "error", event)?;
            }
            tx.commit()?;
        }
        live.chunk = None;
        if let Some(event) = error_event {
            self.send(&live, "error", event);
        }
        self.send(
            &live,
            "turn_finished",
            json!({"status": status, "checkpoint": checkpoint, "finished_at": finished_at}),
        );
        daemon.plugins.dispatch_event(
            "acp.turn_completed",
            json!({
                "workspace_id": self.workspace_id,
                "thread_id": self.id,
                "status": status,
            }),
        );
        let summary_text = live
            .turn
            .as_ref()
            .map(|t| t.answer.clone())
            .unwrap_or_default();
        // Um repasse nunca vira um prompt comum pelo caminho de modelo reserva.
        if live.turn.as_ref().is_some_and(|t| t.bot_delegation) {
            live.last_prompt = None;
        }
        live.turn = None;
        let done = status == "completed" && live.queued_prompts.is_empty();
        let state = match status {
            "completed" => AgentState::Done,
            "error" => AgentState::Error,
            _ => AgentState::Idle,
        };
        self.state(daemon, &live, state);
        drop(live);
        // Subagentes terminam no meio do trabalho; só a conversa do usuário avisa.
        if done && daemon.agents.child(&self.id).is_none() {
            daemon.attention().finished();
        }
        daemon
            .agents
            .complete_followup_for_thread(daemon, &self.id, status, &summary_text);
        Ok(())
    }

    pub(super) fn drain_queue(self: &Arc<Self>, daemon: &Arc<Daemon>) {
        let failed_turn = {
            let mut live = self.live();
            if live.retired
                || live.turn.is_some()
                || !live.pending.is_empty()
                || daemon.agents.awaiting_user_response(&self.id)
            {
                return;
            }
            if let Some(item) = live.queued_prompts.front().cloned() {
                if item.status == steer::SENDING {
                    return;
                }
                let available = super::bot_delegation::ensure_available(&daemon.db(), &self.id);
                let started =
                    available.and_then(|()| self.start_prompt(daemon, &mut live, item, None, None));
                let failed_turn = if live.turn.is_some() {
                    // Mesmo se o envio falhar, já existe um turno no histórico para a mensagem.
                    live.queued_prompts.pop_front();
                    started.err()
                } else {
                    if let Err(error) = started {
                        eprintln!("mensagem da fila: {error:#}");
                        if let Some(item) = live.queued_prompts.front_mut() {
                            item.status = "start_failed".into();
                        }
                    }
                    None
                };
                let items: Vec<&QueuedPrompt> = live.queued_prompts.iter().collect();
                self.send(&live, "queue_updated", json!({ "items": items }));
                failed_turn
            } else {
                None
            }
        };
        if let Some(error) = failed_turn {
            self.finish(daemon, "error", Some(error.to_string()), None);
        }
        daemon.agents.release_waiting_followups(daemon);
    }

    /// Sobe o processo do agente e a tarefa que o atende.
    pub(super) fn start(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        live: &mut Live,
        initial_config: Option<(String, String)>,
    ) -> Result<()> {
        live.generation += 1;
        live.options_ready = None;
        live.options_failed = false;
        let commands = self.spawn_connection(daemon, live.generation, initial_config);
        live.options_failed = commands.is_err();
        live.commands = Some(commands?);
        Ok(())
    }

    fn spawn_connection(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        generation: u64,
        initial_config: Option<(String, String)>,
    ) -> Result<mpsc::Sender<Command>> {
        let (provider_id, saved, root) = {
            let db = daemon.db();
            let (provider, session): (String, Option<String>) = db.query_row(
                "SELECT provider_id, acp_session_id FROM agent_threads WHERE id = ?1",
                [&self.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let root = workspace::find(&db, &self.workspace_id)?.path;
            (provider, session, root)
        };
        let root = match daemon.agents.child(&self.id) {
            Some(child) => {
                ensure!(
                    child.cwd.is_dir(),
                    trf!(
                        "o diretório deste subagente não existe mais: {}",
                        "this subagent's directory no longer exists: {}",
                        child.cwd.display()
                    )
                );
                child.cwd.to_string_lossy().into_owned()
            }
            None => root,
        };
        let root_dir = PathBuf::from(&root);
        let provider = providers(daemon)
            .into_iter()
            .find(|p| p.id == provider_id && p.available)
            .with_context(|| {
                trf!(
                    "CLI do provedor {provider_id} não encontrada no PATH",
                    "CLI of provider {provider_id} not found in PATH"
                )
            })?;
        let home = env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        ensure!(
            provider_env_is_isolated(&provider, &home),
            trf!(
                "perfil adicional {provider_id} aponta para o diretório da conta padrão; reconfigure a conta",
                "additional profile {provider_id} points to the default account directory; reconfigure the account"
            )
        );
        // Nas conversas o usuário decide quando compactar; o teto do Flux é só dos subagentes.
        let mut provider = provider;
        let subagent = daemon.agents.child(&self.id).is_some();
        let window_cap = if subagent {
            lean::native_compaction(&mut provider, &daemon.paths.runtime);
            Some(context::SUBAGENT_CEILING)
        } else {
            lean::user_window(&provider)
        };
        prefer_session_mcp(&mut provider);
        let (program, args) = provider.command.split_first().context("comando vazio")?;
        let agent = AcpAgent::new(
            AcpAgentConfig::new(program)
                .args(args.iter().cloned())
                .envs(provider.env),
        );
        let (commands, receiver) = mpsc::channel(8);
        let session = Arc::clone(self);
        let daemon = Arc::clone(daemon);
        tokio::spawn(async move {
            {
                let mut live = session.live();
                (live.subagent, live.window_cap) = (subagent, window_cap);
            }
            let ran = session
                .run(
                    &daemon,
                    generation,
                    provider_id,
                    agent,
                    root_dir,
                    saved,
                    initial_config,
                    receiver,
                )
                .await;
            if let Err(error) = ran {
                let stale = {
                    let mut live = session.live();
                    if live.generation != generation {
                        true
                    } else {
                        live.commands = None;
                        live.options_ready = None;
                        live.options_failed = true;
                        if live.mobile_config_update == MobileConfigUpdate::Applying {
                            live.mobile_config_update = MobileConfigUpdate::Failed;
                        }
                        false
                    }
                };
                if !stale && session.finish(&daemon, "error", Some(format!("{error}")), None) {
                    session.fail_over(&daemon, &error);
                }
            }
        });
        Ok(commands)
    }

    pub(super) fn bind_mcp_delegation(&self, generation: u64) -> Result<Arc<McpDelegationKey>> {
        let key = Arc::new(McpDelegationKey(crate::credentials::random_hex(32)?));
        let mut live = self.live();
        ensure!(
            !live.retired && live.generation == generation,
            "stale ACP session"
        );
        live.mcp_delegation = Some((generation, Arc::downgrade(&key)));
        Ok(key)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        generation: u64,
        provider_id: String,
        agent: AcpAgent,
        root: PathBuf,
        saved: Option<String>,
        initial_config: Option<(String, String)>,
        mut commands: mpsc::Receiver<Command>,
    ) -> Result<(), agent_client_protocol::Error> {
        // A capacidade é entregue apenas ao MCP stdio desta conexão, não ao RPC público
        // nem a subagentes. A referência forte expira junto com o loop do provedor.
        let _mcp_key = if daemon.agents.child(&self.id).is_none() {
            Some(
                self.bind_mcp_delegation(generation)
                    .map_err(|_| agent_client_protocol::Error::internal_error())?,
            )
        } else {
            None
        };
        let (updates, asks) = (Arc::clone(self), Arc::clone(self));
        let (updates_daemon, asks_daemon) = (Arc::clone(daemon), Arc::clone(daemon));
        let updates_provider = provider_id.clone();
        let asks_root = root.clone();
        Client
            .v1()
            .name("flux")
            .on_receive_notification(
                async move |notification: SessionNotification, _| {
                    updates.update(
                        &updates_daemon,
                        generation,
                        &updates_provider,
                        notification.update,
                    );
                    Ok(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .on_receive_request(
                async move |request: RequestPermissionRequest, responder, connection| {
                    let decision = asks.ask(&asks_daemon, &request, &asks_root, generation);
                    // Esperar aqui travaria a leitura das próximas mensagens.
                    connection.spawn(async move {
                        let allow = match decision {
                            Decision::Allow => Some(true),
                            Decision::Wait(answer) => answer.await.ok(),
                        };
                        responder.respond(RequestPermissionResponse::new(outcome(
                            &request.options,
                            allow,
                        )))
                    })
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_with(agent, async |connection: ConnectionTo<Agent>| {
                let mut id = self
                    .open(
                        daemon,
                        generation,
                        &provider_id,
                        &connection,
                        &root,
                        saved,
                        initial_config,
                        false,
                    )
                    .await?;
                while let Some(command) = commands.recv().await {
                    match command {
                        Command::Prompt { text, attachments } => {
                            let ended = self
                                .turn(
                                    daemon,
                                    generation,
                                    &provider_id,
                                    &connection,
                                    &mut id,
                                    &root,
                                    text,
                                    attachments,
                                    &mut commands,
                                )
                                .await;
                            match ended {
                                Ok(true) => self.drain_queue(daemon),
                                Ok(false) => {}
                                Err(error) => self.fail_over(daemon, &error),
                            }
                        }
                        Command::SetConfig {
                            config_id,
                            value,
                            thread_scoped,
                        } => {
                            self.apply_config(
                                daemon,
                                generation,
                                &provider_id,
                                &connection,
                                &id,
                                config_id,
                                value,
                                thread_scoped,
                            )
                            .await;
                        }
                        // Sem turno: soltar `reply` mantém a mensagem na fila.
                        Command::Cancel | Command::Steer { .. } => {}
                    }
                }
                Ok(())
            })
            .await
    }

    /// Retoma a conversa anterior quando o agente sabe; senão começa outra.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn open(
        &self,
        daemon: &Daemon,
        generation: u64,
        provider_id: &str,
        connection: &ConnectionTo<Agent>,
        root: &Path,
        saved: Option<String>,
        initial_config: Option<(String, String)>,
        reopen: bool,
    ) -> Result<SessionId, agent_client_protocol::Error> {
        // Numa conexão já inicializada só se abre outra sessão (`saved` vem vazio).
        let mut load_session = false;
        if !reopen {
            let agent = connection
                .send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await?;
            load_session = agent.agent_capabilities.load_session;
            let mut live = self.live();
            live.supports_image = agent.agent_capabilities.prompt_capabilities.image;
            live.steering = steer::supported(agent.meta.as_ref());
        }
        let mut session_id = None;
        let mut initial_opts = None;
        let child = daemon.agents.child(&self.id);
        let mcp_key = self
            .live()
            .mcp_delegation
            .as_ref()
            .and_then(|(owner, key)| (*owner == generation).then(|| key.upgrade()).flatten());
        let mut mcp_servers = flux_mcp_servers(&self.id, child.is_some(), mcp_key.as_deref());
        if browser_neo(&daemon.db(), &self.id) {
            mcp_servers.push(neo_mcp_server());
        }
        let had_session = saved.is_some();
        if let Some(saved) = saved
            && load_session
        {
            let id = SessionId::new(saved);
            {
                let mut live = self.live();
                if live.retired || live.generation != generation {
                    return Err(agent_client_protocol::Error::internal_error());
                }
                live.loading_history = Some(generation);
            }
            let replay = HistoryReplay(self, generation);
            let mut load_req = LoadSessionRequest::new(id.clone(), root);
            load_req.mcp_servers = mcp_servers.clone();
            let loaded = connection.send_request(load_req).block_task().await;
            drop(replay);
            {
                let live = self.live();
                if live.retired || live.generation != generation {
                    return Err(agent_client_protocol::Error::internal_error());
                }
            }
            if let Ok(loaded) = loaded {
                session_id = Some(id);
                initial_opts = loaded.config_options;
            }
        }
        let id = match session_id {
            Some(id) => id,
            None => {
                // O agente não retomou: o histórico salvo vai junto da próxima mensagem.
                self.live().replay_history = had_session;
                let mut req = NewSessionRequest::new(root);
                req.mcp_servers = mcp_servers;
                let created = connection.send_request(req).block_task().await?;
                let id = created.session_id;
                initial_opts = created.config_options;
                if self.live().generation == generation {
                    let saved = daemon.db().execute(
                        "UPDATE agent_threads SET acp_session_id = ?2 WHERE id = ?1",
                        params![self.id, id.0.as_ref()],
                    );
                    if let Err(error) = saved {
                        eprintln!("sessão do agente: {error:#}");
                    }
                }
                id
            }
        };
        // Reaplica modelo/effort persistidos do provedor (e eventual escolha inicial),
        // aplicando `model` antes de `thought_level`/`effort` para evitar reset pelo agente.
        let mut desired = match &child {
            Some(child) => {
                let options = initial_opts.clone().map(extract_config_options);
                subagents::child_config(child, &options.unwrap_or_default())
            }
            None => load_provider_config(&daemon.db(), provider_id),
        };
        if child.is_none() {
            let scoped = (|| -> rusqlite::Result<BTreeMap<String, String>> {
                let db = daemon.db();
                let mut query = db.prepare(
                    "SELECT config_id, value FROM agent_thread_config
                     WHERE thread_id = ?1 AND provider_id = ?2",
                )?;
                query
                    .query_map(params![self.id, provider_id], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })?
                    .collect()
            })();
            if let Ok(scoped) = scoped {
                desired.extend(scoped);
            }
        }
        // Uma troca automática para a reserva ainda deve aplicar o modelo escolhido para ela.
        let pinned: Option<String> = daemon
            .db()
            .query_row(
                "SELECT model FROM agent_threads WHERE id = ?1",
                [&self.id],
                |row| row.get(0),
            )
            .ok()
            .flatten();
        if let Some(model) = pinned {
            self.live().expected_model = Some(model.clone());
            desired.insert("model".to_owned(), model);
        }
        // Quem escolheu já salvou a preferência; a reserva automática não a altera.
        if let Some((config_id, value)) = initial_config {
            desired.insert(config_id, value);
        }
        if !desired.is_empty() {
            let mut ordered: Vec<(String, String)> = desired.into_iter().collect();
            ordered.sort_by_key(|(k, _)| {
                let lower = k.to_ascii_lowercase();
                if lower.contains("model") { 0 } else { 1 }
            });
            for (config_id, value) in ordered {
                let already_set = initial_opts.as_ref().is_some_and(|opts| {
                    extract_config_options(opts.clone())
                        .iter()
                        .any(|o| o.id == config_id && o.current == value)
                });
                if already_set {
                    continue;
                }
                let req = SetSessionConfigOptionRequest::new(id.clone(), config_id, value.as_str());
                if let Ok(res) = connection.send_request(req).block_task().await {
                    initial_opts = Some(res.config_options);
                }
            }
        }
        self.set_config_options(daemon, generation, provider_id, initial_opts);
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn apply_config(
        &self,
        daemon: &Daemon,
        generation: u64,
        provider_id: &str,
        connection: &ConnectionTo<Agent>,
        id: &SessionId,
        config_id: String,
        value: String,
        thread_scoped: bool,
    ) {
        let req = SetSessionConfigOptionRequest::new(id.clone(), config_id.clone(), value.as_str());
        let mut accepted_category = None;
        if let Ok(res) = connection.send_request(req).block_task().await {
            if thread_scoped {
                accepted_category = extract_config_options(res.config_options.clone())
                    .into_iter()
                    .find(|option| option.id == config_id && option.current == value)
                    .map(|option| option.category);
            }
            self.set_config_options(daemon, generation, provider_id, Some(res.config_options));
        }
        if thread_scoped {
            let mut live = self.live();
            if live.generation != generation || live.retired {
                return;
            }
            let save = |category: &str| -> rusqlite::Result<()> {
                let db = daemon.db();
                let tx = db.unchecked_transaction()?;
                tx.execute(
                    "INSERT INTO agent_thread_config (thread_id, provider_id, config_id, value)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT (thread_id, provider_id, config_id)
                     DO UPDATE SET value = excluded.value",
                    params![self.id, provider_id, config_id, value],
                )?;
                if category == "model" {
                    tx.execute(
                        "UPDATE agent_threads SET model = NULL WHERE id = ?1",
                        [&self.id],
                    )?;
                }
                tx.commit()
            };
            if accepted_category
                .as_deref()
                .is_some_and(|category| save(category).is_ok())
            {
                if accepted_category.as_deref() == Some("model") {
                    live.expected_model = None;
                }
                live.mobile_config_update = MobileConfigUpdate::Idle;
            } else {
                live.mobile_config_update = MobileConfigUpdate::Failed;
            }
        }
    }

    pub(super) async fn checkpoint(&self, daemon: &Daemon, root: &Path) -> Option<u32> {
        let (keep, days) = {
            let config = daemon.config.read().unwrap_or_else(|e| e.into_inner());
            (
                config.workspaces.checkpoint_max_per_thread as usize,
                config.workspaces.checkpoint_retention_days,
            )
        };
        let age = Duration::from_secs(u64::from(days) * 24 * 60 * 60);
        let (root, tmp, id) = (
            root.to_owned(),
            daemon.paths.runtime.clone(),
            self.id.clone(),
        );
        let created = spawn_blocking(move || git::checkpoint(&root, &tmp, &id, keep, age)).await;
        // Fora de um repositório Git não há checkpoint.
        created.ok().and_then(Result::ok).map(|c| c.turn)
    }

    /// Sessão ACP que não pôde ser retomada: reenvia o histórico (limitado) e avisa.
    pub(super) fn replay_history(&self, daemon: &Daemon, text: String) -> String {
        let mut live = self.live();
        let Some(number) = live.turn.as_ref().map(|t| t.number) else {
            return text;
        };
        if !std::mem::take(&mut live.replay_history) {
            return text;
        }
        let past = self.past_turns(daemon, number);
        if past.is_empty() {
            return text;
        }
        self.mark_context_reset(daemon, &live);
        self.event(
            daemon,
            &mut live,
            "notice",
            json!({"message": tr!("O agente não retomou a sessão anterior. O histórico salvo foi reenviado como texto, limitado ao orçamento; partes antigas podem ter ficado de fora.", "The agent did not resume the previous session. The saved history was resent as text, limited to the budget; older parts may have been left out.")}),
        );
        build_handoff(&past, &text, HANDOFF_CHAR_BUDGET)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn turn(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        generation: u64,
        provider_id: &str,
        connection: &ConnectionTo<Agent>,
        id: &mut SessionId,
        root: &Path,
        text: String,
        attachments: Vec<ChatAttachment>,
        commands: &mut mpsc::Receiver<Command>,
    ) -> Result<bool, agent_client_protocol::Error> {
        let text = self.replay_history(daemon, text);
        let mismatch = {
            let mut live = self.live();
            live.expected_model.take().and_then(|expected| {
                let current = live.config_options.iter().find(|o| o.id == "model");
                (current.map(|o| &o.current) != Some(&expected)).then_some(expected)
            })
        };
        if let Some(expected) = mismatch {
            let mut live = self.live();
            let message = trf!(
                "O provedor não confirmou o modelo reserva {expected}; o turno usa o padrão dele.",
                "The provider did not confirm the reserve model {expected}; the turn uses its default."
            );
            self.event(daemon, &mut live, "notice", json!({"message": message}));
        }
        // Checkpoints de uma conversa em worktree ficam na própria worktree.
        let checkpoint_root = daemon
            .agents
            .child(&self.id)
            .map(|c| c.cwd)
            .unwrap_or_else(|| root.to_path_buf());
        let before = self.checkpoint(daemon, &checkpoint_root).await;
        let ready = self
            .make_room(
                daemon,
                generation,
                provider_id,
                connection,
                id,
                root,
                text,
                commands,
            )
            .await;
        let text = match ready {
            context::Ready::Send(text) => text,
            context::Ready::Cancelled => {
                self.finish(daemon, "cancelled", None, None);
                return Ok(false);
            }
            context::Ready::Failed(error) => {
                return match self.finish(daemon, "error", Some(error.to_string()), None) {
                    true => Err(error),
                    false => Ok(false),
                };
            }
            context::Ready::Closed => return Ok(false),
        };
        let supports_image = self.live().supports_image;
        let context_size = self.live().context_size;
        // Sem uso informado não dá para perceber que o agente compactou: manda inteiro.
        let text = {
            let mut live = self.live();
            if live.context_used > 0 {
                lean::slim(text, id.0.as_ref(), &mut live.delivered)
            } else {
                live.delivered.clear();
                text
            }
        };
        let chunks = context::split_for_window(&text, context_size);
        if chunks.len() > 1 {
            let mut live = self.live();
            self.event(
                daemon,
                &mut live,
                "notice",
                json!({
                    "message": trf!("Tarefa maior que a janela de contexto dividida em {} partes sequenciais.", "Task larger than the context window split into {} sequential parts.",
                        chunks.len()
                    )
                }),
            );
        }
        let mut response = None;
        for (index, chunk) in chunks.iter().enumerate() {
            if self.live().ceiling_hit {
                break;
            }
            let chunk_text = if index == 0 {
                chunk.clone()
            } else {
                format!("[Parte {}/{} da tarefa]\n{chunk}", index + 1, chunks.len())
            };
            let images: &[ChatAttachment] = if index == 0 { &attachments } else { &[] };
            let blocks = prompt_blocks(chunk_text, images, supports_image);
            response = self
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
            if !matches!(response, Some(Ok(_))) {
                break;
            }
        }
        let ceiling_hit = self.live().ceiling_hit;
        let after = self.checkpoint(daemon, &checkpoint_root).await;
        // "antes..depois": o diff do turno e o ponto para onde voltar.
        let checkpoint = before.zip(after).map(|(a, b)| format!("{a}..{b}"));
        if ceiling_hit {
            self.finish(
                daemon,
                "error",
                Some(
                    tr!(
                        "Teto rígido de contexto atingido; o turno foi interrompido.",
                        "Hard context cap reached; the turn was interrupted."
                    )
                    .into(),
                ),
                checkpoint,
            );
            return Ok(false);
        }
        let Some(response) = response else {
            return Ok(false);
        };
        match response {
            Ok(response) => {
                let status = match response.stop_reason {
                    StopReason::Cancelled => "cancelled",
                    _ => "completed",
                };
                Ok(self.finish(daemon, status, None, checkpoint) && status == "completed")
            }
            Err(error) => match self.finish(daemon, "error", Some(error.to_string()), checkpoint) {
                true => Err(error),
                false => Ok(false),
            },
        }
    }

    /// Envia um prompt atendendo cancelamento e troca de configuração. `None`: canal fechado.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn request(
        &self,
        daemon: &Daemon,
        generation: u64,
        provider_id: &str,
        connection: &ConnectionTo<Agent>,
        id: &SessionId,
        blocks: Vec<ContentBlock>,
        commands: &mut mpsc::Receiver<Command>,
    ) -> Option<Result<PromptResponse, agent_client_protocol::Error>> {
        let prompt = PromptRequest::new(id.clone(), blocks);
        let response = connection.send_request(prompt).block_task();
        tokio::pin!(response);
        let usage_notify = Arc::clone(&self.live().usage_notify);
        let mut ceiling_cancelled = false;
        loop {
            tokio::select! {
                response = &mut response => return Some(response),
                _ = usage_notify.notified(), if !ceiling_cancelled => {
                    if self.live().ceiling_hit {
                        ceiling_cancelled = true;
                        let _ = connection.send_notification(CancelNotification::new(id.clone()));
                    }
                }
                command = commands.recv() => match command {
                    Some(Command::Cancel) => {
                        let _ = connection.send_notification(CancelNotification::new(id.clone()));
                    }
                    Some(Command::SetConfig { config_id, value, thread_scoped }) => {
                        self.apply_config(
                            daemon,
                            generation,
                            provider_id,
                            connection,
                            id,
                            config_id,
                            value,
                            thread_scoped,
                        )
                        .await;
                    }
                    Some(Command::Steer { blocks, reply }) => {
                        // Prompt interno em curso: descartar a resposta devolve à fila.
                        if self.live().capture.is_none() && !ceiling_cancelled {
                            steer::deliver(connection, id, blocks, reply);
                        }
                    }
                    Some(Command::Prompt { .. }) => {}
                    None => return None,
                },
            }
        }
    }
}
