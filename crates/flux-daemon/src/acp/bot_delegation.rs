//! A execução de um repasse sempre exige a UI autenticada.
use super::*;
use flux_protocol::BotDelegation;

pub(super) fn ensure_available(db: &rusqlite::Connection, thread: &str) -> Result<()> {
    let active: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_delegations WHERE status = 'running'
         AND (source_thread_id = ?1 OR target_thread_id = ?1))",
        [thread],
        |r| r.get(0),
    )?;
    ensure!(
        !active,
        "Bot participa de um repasse em andamento / bot has an active handoff"
    );
    Ok(())
}

pub(super) fn history(db: &rusqlite::Connection, thread: &str) -> Result<Vec<BotDelegation>> {
    Ok(db
        .prepare(
            "SELECT d.id, d.source_thread_id, d.target_thread_id, d.source_name, d.target_name,
         d.task, CASE WHEN d.status = 'running' AND t.status = 'running'
                           AND target.state = 'waiting_approval' THEN 'waiting_approval'
                      ELSE d.status END,
         d.error, d.created_at, COALESCE(d.output, substr(t.assistant_text,1,16000))
         FROM bot_delegations d LEFT JOIN agent_turns t ON t.id = d.turn_id
         JOIN agent_threads target ON target.id = d.target_thread_id
         WHERE d.source_thread_id = ?1 OR (d.target_thread_id = ?1 AND d.status <> 'proposed')
         ORDER BY (d.status = 'proposed') DESC, d.created_at DESC, d.rowid DESC LIMIT 40",
        )?
        .query_map([thread], |r| {
            Ok(BotDelegation {
                id: r.get(0)?,
                source_thread_id: r.get(1)?,
                target_thread_id: r.get(2)?,
                source_name: r.get(3)?,
                target_name: r.get(4)?,
                task: r.get(5)?,
                status: r.get(6)?,
                error: r.get(7)?,
                created_at: r.get(8)?,
                output: r.get(9)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Só repete a gravação terminal; jamais reenvia um prompt.
pub(super) fn retry_persistence(mut save: impl FnMut() -> Result<()> + Send + 'static) {
    tokio::spawn(async move {
        let mut delay = Duration::from_millis(50);
        loop {
            tokio::time::sleep(delay).await;
            if save().is_ok() {
                break;
            }
            delay = (delay * 2).min(Duration::from_secs(5));
        }
    });
}

fn idle(hub: &Hub, session: &Session, live: &Live) -> Result<()> {
    ensure!(
        !live.retired
            && live.turn.is_none()
            && live.pending.is_empty()
            && live.queued_prompts.is_empty()
            && !hub.awaiting_user_response(&session.id),
        "Bot ocupado / bot is busy"
    );
    Ok(())
}

fn bot_info(db: &rusqlite::Connection, thread: &str) -> Result<(String, String, String)> {
    db.query_row(
        "SELECT t.workspace_id,t.permission_mode,b.title FROM agent_bots bot
        JOIN agent_threads t ON t.id = bot.thread_id JOIN blocks b ON b.id = t.block_id
        WHERE t.id = ?1",
        [thread],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .optional()?
    .context("Bot não encontrado / bot not found")
}

impl Hub {
    /// Um agente pode consultar destinatários e registrar uma proposta, nunca executá-la.
    pub(crate) fn propose_bot_handoff(
        &self,
        daemon: &Daemon,
        admission: McpDelegationAdmission,
        params: &Value,
    ) -> Result<Value> {
        let removals = self
            .bot_handoff_lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let session = &admission.parent;
        let live = session.live();
        ensure!(
            !live.retired
                && live.generation == admission.generation
                && live.loading_history != Some(admission.generation)
                && live.capture.is_none()
                && live
                    .mcp_delegation
                    .as_ref()
                    .is_some_and(|(_, key)| key.ptr_eq(&admission.key))
                && admission.key.strong_count() != 0
                && live
                    .turn
                    .as_ref()
                    .is_some_and(|turn| !turn.bot_delegation && !turn.finishing),
            "Propostas exigem um turno ativo e não delegado / proposals require an active, non-delegated turn"
        );
        let source = &session.id;
        let db = daemon.db();
        ensure_available(&db, source)?;
        let (workspace, mode, name) = bot_info(&db, source)?;
        ensure!(
            workspace == session.workspace_id && mode == live.mode.as_str(),
            "Perfil do bot mudou / bot profile changed"
        );
        Self::ensure_workspace_not_removing(&removals, &workspace::find(&db, &workspace)?)?;
        if params["target_thread_id"].is_null() && params["task"].is_null() {
            let candidates = db
                .prepare(
                    "SELECT t.id,b.title FROM agent_bots bot
                JOIN agent_threads t ON t.id = bot.thread_id JOIN blocks b ON b.id = t.block_id
                WHERE t.id <> ?1 AND t.workspace_id = ?2 AND t.permission_mode = ?3
                ORDER BY b.title,t.id LIMIT 100",
                )?
                .query_map(params![source, workspace, mode], |r| {
                    Ok(json!({"thread_id":r.get::<_,String>(0)?,"name":r.get::<_,String>(1)?}))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            return Ok(json!({"candidates":candidates}));
        }
        let target = params["target_thread_id"]
            .as_str()
            .context("missing target_thread_id")?;
        let task = bots::field(&params["task"], 4000)?;
        ensure!(!task.is_empty(), "Tarefa obrigatória / task required");
        ensure!(target != source, "Escolha outro bot / choose another bot");
        let (target_workspace, target_mode, target_name) = bot_info(&db, target)?;
        ensure!(
            workspace == target_workspace && mode == target_mode,
            "Os bots precisam compartilhar projeto e modo de permissão / bots must share workspace and permission mode"
        );
        let existing: Option<String> = db.query_row("SELECT id FROM bot_delegations WHERE source_thread_id = ?1
            AND target_thread_id = ?2 AND task = ?3 AND proposal_workspace = ?4 AND proposal_mode = ?5 AND status = 'proposed'",
            params![source,target,task,workspace,mode], |r| r.get(0)).optional()?;
        if let Some(id) = existing {
            return Ok(json!({"id":id,"status":"proposed"}));
        }
        let count: u32 = db.query_row("SELECT count(*) FROM bot_delegations WHERE source_thread_id = ?1 AND status = 'proposed'", [source], |r| r.get(0))?;
        ensure!(
            count < 5,
            "Limite de 5 propostas pendentes / limit of 5 pending proposals"
        );
        let id = new_id("proposal");
        db.execute("INSERT INTO bot_delegations(id,source_thread_id,target_thread_id,source_name,target_name,task,status,created_at,proposal_workspace,proposal_mode)
            VALUES(?1,?2,?3,?4,?5,?6,'proposed',?7,?8,?9)", params![id,source,target,name,target_name,task,now(),workspace,mode])?;
        Ok(json!({"id":id,"status":"proposed"}))
    }

    /// Só é chamada por bot_work_action, restrita à UI no servidor.
    pub(crate) fn delegate_bot(&self, daemon: &Arc<Daemon>, params: &Value) -> Result<()> {
        let removals = self
            .bot_handoff_lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let source = params["thread_id"].as_str().context("missing thread_id")?;
        let proposal = if params["action"] == "delegate_approve" {
            let id = params["id"].as_str().context("missing proposal id")?;
            let record = daemon.db().query_row(
                "SELECT target_thread_id,task,proposal_workspace,proposal_mode,status FROM bot_delegations
                 WHERE id = ?1 AND source_thread_id = ?2 AND proposal_workspace IS NOT NULL",
                params![id,source], |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?)),
            ).optional()?.context("Proposta não encontrada / proposal not found")?;
            if record.4 != "proposed" {
                return Ok(()); // A aprovação já foi admitida.
            }
            Some((id, record))
        } else {
            None
        };
        let (target, task, key) = if let Some((_, (target, task, ..))) = &proposal {
            (target.as_str(), task.clone(), None)
        } else {
            let target = params["target_thread_id"]
                .as_str()
                .context("missing target_thread_id")?;
            let task = bots::field(&params["task"], 4000)?;
            ensure!(!task.is_empty(), "Tarefa obrigatória / task required");
            let key = params["request_key"]
                .as_str()
                .context("missing request_key")?;
            ensure!(
                (1..=100).contains(&key.len())
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
                "invalid request_key"
            );
            let existing: Option<(String, String, String)> = daemon.db().query_row(
                "SELECT source_thread_id,target_thread_id,task FROM bot_delegations WHERE request_key = ?1",
                [key], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            ).optional()?;
            if let Some((old_source, old_target, old_task)) = existing {
                ensure!(
                    old_source == source && old_target == target && old_task == task,
                    "Chave de repasse já usada para outro pedido / handoff key already used for another request"
                );
                return Ok(());
            }
            (target, task, Some(key))
        };
        ensure!(source != target, "Escolha outro bot / choose another bot");
        ensure!(
            !self
                .followups_snapshot(daemon)
                .iter()
                .any(
                    |f| (f.parent_thread_id == source || f.parent_thread_id == target)
                        && matches!(f.status.as_str(), "waiting" | "running")
                ),
            "Bot tem trabalho pendente / bot has pending work"
        );
        ensure!(
            !self
                .pending_worktree_requests
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .any(|r| r.thread_id == source || r.thread_id == target),
            "Bot aguarda aprovação de worktree / bot awaits worktree approval"
        );
        {
            let db = daemon.db();
            for thread in [source, target] {
                let ws: String = db.query_row(
                    "SELECT workspace_id FROM agent_threads WHERE id = ?1",
                    [thread],
                    |r| r.get(0),
                )?;
                Self::ensure_workspace_not_removing(&removals, &workspace::find(&db, &ws)?)?;
            }
        }
        let source_session = self.session(daemon, source)?;
        let target_session = self.session(daemon, target)?;
        let id = proposal
            .as_ref()
            .map_or_else(|| new_id("handoff"), |(id, _)| (*id).to_owned());
        let prompt = {
            // Ordem estável inclusive para A→B/B→A. Nunca adquirir live segurando o DB.
            let (first, second) = if source < target {
                (&source_session, &target_session)
            } else {
                (&target_session, &source_session)
            };
            let first_live = first.live();
            let second_live = second.live();
            idle(self, first, &first_live)?;
            idle(self, second, &second_live)?;
            let (source_live, target_live) = if source < target {
                (&first_live, &second_live)
            } else {
                (&second_live, &first_live)
            };
            let db = daemon.db();
            ensure_available(&db, source)?;
            ensure_available(&db, target)?;
            // Revalida os dados persistidos: uma troca de projeto pode ter substituído a Arc.
            let (source_ws, source_mode, source_name) = bot_info(&db, source)?;
            let (target_ws, target_mode, target_name) = bot_info(&db, target)?;
            if let Some((_, (_, _, workspace, mode, _))) = &proposal {
                ensure!(
                    &source_ws == workspace && &source_mode == mode,
                    "Projeto ou permissão mudou desde a proposta / workspace or permission changed since the proposal"
                );
            }
            ensure!(
                source_ws == target_ws
                    && source_ws == source_session.workspace_id
                    && target_ws == target_session.workspace_id,
                "Os bots precisam estar no mesmo projeto / bots must share a workspace"
            );
            ensure!(
                source_mode == target_mode
                    && source_mode == source_live.mode.as_str()
                    && target_mode == target_live.mode.as_str(),
                "Os bots precisam ter o mesmo modo de permissão / bots must use the same permission mode"
            );
            // Também cobre a janela entre a reserva de uma rotina/subagente e seu prompt.
            for thread in [source, target] {
                let busy: bool = db.query_row("SELECT
                    EXISTS(SELECT 1 FROM bot_runs WHERE thread_id = ?1 AND status = 'running') OR
                    EXISTS(SELECT 1 FROM agent_turns WHERE thread_id = ?1 AND status IN ('running','waiting_approval')) OR
                    EXISTS(SELECT 1 FROM subagents s JOIN agent_turns t ON t.thread_id = s.child_thread_id
                           WHERE s.parent_thread_id = ?1 AND t.status IN ('running','waiting_approval'))",
                    [thread], |r| r.get(0))?;
                ensure!(!busy, "Bot ocupado / bot is busy");
            }
            if proposal.is_some() {
                ensure!(db.execute("UPDATE bot_delegations SET status = 'running', source_name = ?2, target_name = ?3, created_at = ?4
                    WHERE id = ?1 AND status = 'proposed'", params![id,source_name,target_name,now()])? == 1,
                    "Proposta não encontrada / proposal not found");
            } else {
                db.execute("INSERT INTO bot_delegations(id,source_thread_id,target_thread_id,source_name,target_name,task,status,created_at,request_key)
                    VALUES(?1,?2,?3,?4,?5,?6,'running',?7,?8)", params![id,source,target,source_name,target_name,task,now(),key])?;
            }
            format!(
                "Repasse explícito de {source_name} ({source}) para {target_name} ({target}), autorizado pelo usuário na tela Trabalho do bot.\n\n{task}\n\nEntregue o resultado nesta conversa. Respeite as permissões e solicite aprovação quando necessário. Não repasse esta tarefa a outro bot ou subagente."
            )
        };
        // A reserva persistida impede prompts/rotinas/edições entre a admissão e o envio.
        let result = target_session.prompt_tracked(
            daemon,
            prompt,
            None,
            Vec::new(),
            false,
            false,
            None,
            Some(&id),
        );
        if let Err(error) = result {
            let error = error.to_string();
            if target_session.live().turn.is_some() {
                target_session.finish(daemon, "error", Some(error), None);
            } else {
                let daemon = daemon.clone();
                let save = move || -> Result<()> {
                    daemon.db().execute("UPDATE bot_delegations SET status = 'error', error = ?2 WHERE id = ?1 AND status = 'running' AND turn_id IS NULL", params![id, error])?;
                    Ok(())
                };
                if let Err(error) = save() {
                    eprintln!("Falha ao salvar repasse recusado: {error:#}");
                    retry_persistence(save);
                }
            }
            // A chave foi admitida. A entrega (inclusive erro) pertence ao histórico.
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Config, db, server::Paths};

    struct Fixture {
        dir: tempfile::TempDir,
        daemon: Arc<Daemon>,
        bots: Vec<String>,
        commands: Vec<mpsc::Receiver<Command>>,
    }
    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut config = Config::default();
        config.acp.providers.insert(
            "test".into(),
            crate::config::Provider {
                command: vec!["/bin/true".into()],
            },
        );
        let daemon = Daemon::new(
            Paths {
                config: root.join("config"),
                scrollback: root.join("scrollback"),
                runtime: root.join("runtime"),
                worktrees: root.join("worktrees"),
            },
            config,
            db::open(&root.join("flux.db")).unwrap(),
        );
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        daemon
            .workspace_call("project.add", json!({"path":repo}))
            .unwrap();
        let workspaces = daemon.workspace_call("workspace.list", json!({})).unwrap();
        let workspace = workspaces[0]["id"].as_str().unwrap();
        let mut bots = Vec::new();
        let mut commands = Vec::new();
        for name in ["Origem", "Destino", "Terceiro"] {
            let bot = create(
                &daemon,
                Create {
                    workspace_id: workspace.into(),
                    provider_id: Some("test".into()),
                    mode: Some(PermissionMode::Ask),
                },
            )
            .unwrap();
            daemon.db().execute("INSERT INTO agent_bots(thread_id,instructions) VALUES(?1,'Resuma as mudanças.')",[&bot.id]).unwrap();
            daemon.agents.rename_thread(&daemon, &bot.id, name).unwrap();
            let (sender, receiver) = mpsc::channel(16);
            daemon
                .agents
                .session(&daemon, &bot.id)
                .unwrap()
                .live()
                .commands = Some(sender);
            bots.push(bot.id);
            commands.push(receiver);
        }
        Fixture {
            dir,
            daemon,
            bots,
            commands,
        }
    }
    fn request(f: &Fixture, source: usize, target: usize) -> Value {
        json!({"thread_id":f.bots[source],"target_thread_id":f.bots[target],"task":"Entregue um relatório curto.","request_key":new_id("request")})
    }

    #[test]
    fn handoff_proposal_requires_a_user_and_approval_runs_once() {
        let mut f = fixture();
        let hub = &f.daemon.agents;
        let source = hub.session(&f.daemon, &f.bots[0]).unwrap();
        source
            .prompt(
                &f.daemon,
                "Proponha um repasse".into(),
                None,
                vec![],
                false,
                false,
            )
            .unwrap();
        let generation = source.live().generation;
        let lease = source.bind_mcp_delegation(generation).unwrap();
        let auth = json!({"parent_thread_id":f.bots[0],"mcp_delegation_key":lease.0});
        let propose = |params: Value| {
            hub.propose_bot_handoff(&f.daemon, hub.authenticate_mcp_delegation(&auth)?, &params)
        };
        assert!(
            hub.authenticate_mcp_delegation(
                &json!({"parent_thread_id":f.bots[1],"mcp_delegation_key":lease.0})
            )
            .is_err()
        );
        let listed = propose(json!({})).unwrap();
        assert_eq!(listed["candidates"].as_array().unwrap().len(), 2);
        let task = json!({"target_thread_id":f.bots[1],"task":"Revise o resumo sem editar."});
        source.live().turn.as_mut().unwrap().bot_delegation = true;
        assert!(propose(task.clone()).is_err());
        source.live().turn.as_mut().unwrap().bot_delegation = false;
        let id = propose(task.clone()).unwrap()["id"].clone();
        assert_eq!(propose(task.clone()).unwrap()["id"], id);
        let discarded =
            propose(json!({"target_thread_id":f.bots[2],"task":"Rascunho a descartar."})).unwrap()
                ["id"]
                .clone();
        hub.bot_work_action(
            &f.daemon,
            json!({"thread_id":f.bots[1],"action":"delegate_discard","id":discarded}),
        )
        .unwrap();
        assert_eq!(history(&f.daemon.db(), &f.bots[0]).unwrap().len(), 2);
        hub.bot_work_action(
            &f.daemon,
            json!({"thread_id":f.bots[0],"action":"delegate_discard","id":discarded}),
        )
        .unwrap();
        assert!(
            hub.bot_work_action(
                &f.daemon,
                json!({"thread_id":f.bots[0],"action":"delegate_approve","id":discarded})
            )
            .is_err()
        );
        assert!(f.commands[2].try_recv().is_err());
        assert!(f.commands[1].try_recv().is_err());
        assert_eq!(
            history(&f.daemon.db(), &f.bots[0]).unwrap()[0].status,
            "proposed"
        );
        assert!(history(&f.daemon.db(), &f.bots[1]).unwrap().is_empty());
        let act = |bot: usize, action: &str| {
            hub.bot_work_action(
                &f.daemon,
                json!({"thread_id":f.bots[bot],"action":action,"id":id}),
            )
        };
        assert!(act(1, "delegate_approve").is_err());
        assert!(act(0, "delegate_approve").is_err()); // A origem ainda trabalha.
        assert!(source.finish(&f.daemon, "completed", None, None));
        assert!(propose(task).is_err()); // Não há turno ativo.
        let target = hub.session(&f.daemon, &f.bots[1]).unwrap();
        source
            .set_mode(&f.daemon, PermissionMode::Autonomous)
            .unwrap();
        target
            .set_mode(&f.daemon, PermissionMode::Autonomous)
            .unwrap();
        assert!(act(0, "delegate_approve").is_err());
        assert!(f.commands[1].try_recv().is_err());
        source.set_mode(&f.daemon, PermissionMode::Ask).unwrap();
        target.set_mode(&f.daemon, PermissionMode::Ask).unwrap();
        act(0, "delegate_approve").unwrap();
        let Command::Prompt { text, .. } = f.commands[1].try_recv().unwrap() else {
            panic!("expected prompt")
        };
        assert!(text.contains("Revise o resumo sem editar."));
        assert!(target.finish(&f.daemon, "completed", None, None));
        act(0, "delegate_approve").unwrap();
        assert!(f.commands[1].try_recv().is_err());
        for bot in &f.bots[..2] {
            let history = history(&f.daemon.db(), bot).unwrap();
            assert_eq!(history.len(), 1);
            assert_eq!(history[0].status, "completed");
        }
    }

    #[test]
    fn handoff_runs_in_existing_bot_and_is_visible_to_both_sides() {
        let mut f = fixture();
        f.daemon
            .agents
            .bot_work_action(&f.daemon, {
                let mut p = request(&f, 0, 1);
                p["action"] = json!("delegate");
                p
            })
            .unwrap();
        let Command::Prompt { text, .. } = f.commands[1].try_recv().unwrap() else {
            panic!("expected prompt")
        };
        assert!(
            text.contains("Origem") && text.contains("Destino") && text.contains("relatório curto")
        );
        assert!(text.contains("Resuma as mudanças."));
        assert!(f.commands[0].try_recv().is_err());
        let target = f.daemon.agents.session(&f.daemon, &f.bots[1]).unwrap();
        target.live().turn.as_mut().unwrap().answer = "Relatório entregue".into();
        assert!(target.finish(&f.daemon, "completed", None, None));
        assert!(target.live().last_prompt.is_none());
        for bot in &f.bots[..2] {
            let work = f.daemon.agents.bot_work(&f.daemon, bot).unwrap();
            assert_eq!(work["delegations"][0]["status"], "completed");
            assert_eq!(work["delegations"][0]["output"], "Relatório entregue");
            let mode: String = f
                .daemon
                .db()
                .query_row(
                    "SELECT permission_mode FROM agent_threads WHERE id = ?1",
                    [bot],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(mode, "ask");
        }
        assert!(history(&f.daemon.db(), &f.bots[2]).unwrap().is_empty());
        assert!(ensure_available(&f.daemon.db(), &f.bots[0]).is_ok());
    }

    #[test]
    fn handoff_rejects_self_non_bots_busy_different_modes_and_stale_workspaces() {
        let f = fixture();
        let hub = &f.daemon.agents;
        assert!(hub.delegate_bot(&f.daemon, &request(&f, 0, 0)).is_err());
        let mut invalid = request(&f, 0, 1);
        invalid["target_thread_id"] = json!("missing");
        assert!(hub.delegate_bot(&f.daemon, &invalid).is_err());
        let target = hub.session(&f.daemon, &f.bots[1]).unwrap();
        target
            .set_mode(&f.daemon, PermissionMode::Autonomous)
            .unwrap();
        assert!(hub.delegate_bot(&f.daemon, &request(&f, 0, 1)).is_err());
        target.set_mode(&f.daemon, PermissionMode::Ask).unwrap();
        target
            .prompt(&f.daemon, "Em andamento".into(), None, vec![], false, false)
            .unwrap();
        assert!(hub.delegate_bot(&f.daemon, &request(&f, 0, 1)).is_err());
        target.finish(&f.daemon, "completed", None, None);
        // A Arc antiga não pode admitir trabalho após a troca de projeto persistida.
        let second = f.dir.path().join("second");
        std::fs::create_dir_all(&second).unwrap();
        let project = f
            .daemon
            .workspace_call("project.add", json!({"path":second}))
            .unwrap();
        let ws =
            workspace::main_for_project(&f.daemon.db(), project["id"].as_str().unwrap()).unwrap();
        f.daemon
            .db()
            .execute(
                "UPDATE agent_threads SET workspace_id = ?2 WHERE id = ?1",
                params![f.bots[1], ws.id],
            )
            .unwrap();
        assert!(hub.delegate_bot(&f.daemon, &request(&f, 0, 1)).is_err());
        assert!(history(&f.daemon.db(), &f.bots[0]).unwrap().is_empty());
    }

    #[test]
    fn handoff_rejects_mode_changes_on_a_replaced_session_and_mismatched_live_modes() {
        let f = fixture();
        let hub = &f.daemon.agents;
        let target = &f.bots[1];
        let old_session = hub.session(&f.daemon, target).unwrap();
        let original_project = workspace::find(&f.daemon.db(), &old_session.workspace_id)
            .unwrap()
            .project_id;
        let second = f.dir.path().join("second");
        std::fs::create_dir(&second).unwrap();
        let project = f
            .daemon
            .workspace_call("project.add", json!({"path":second}))
            .unwrap();
        for id in [project["id"].as_str().unwrap(), &original_project] {
            hub.update_bot(
                &f.daemon,
                &json!({"thread_id":target,"name":"Destino","project_id":id}),
            )
            .unwrap();
        }
        // A RPC de modo já tinha a Arc quando o bot mudou de projeto e voltou.
        assert_eq!(
            old_session.workspace_id,
            hub.session(&f.daemon, target).unwrap().workspace_id
        );
        assert!(
            old_session
                .set_mode(&f.daemon, PermissionMode::Autonomous)
                .is_err()
        );
        let current = hub.session(&f.daemon, target).unwrap();
        let (sender, _receiver) = mpsc::channel(1);
        current.live().commands = Some(sender);
        current.live().mode = PermissionMode::Autonomous;
        assert!(hub.delegate_bot(&f.daemon, &request(&f, 0, 1)).is_err());
        assert!(history(&f.daemon.db(), &f.bots[0]).unwrap().is_empty());
        current.live().mode = PermissionMode::Ask;
        hub.delegate_bot(&f.daemon, &request(&f, 0, 1)).unwrap();
    }

    #[test]
    fn handoff_started_after_close_prevents_removing_the_worktree() {
        let f = fixture();
        let hub = &f.daemon.agents;
        let repo = f.dir.path().join("repo");
        for args in [
            &["init", "-q"][..],
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.org",
                "commit",
                "-qm",
                "init",
                "--allow-empty",
            ],
        ] {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(&repo)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let main = hub
            .session(&f.daemon, &f.bots[0])
            .unwrap()
            .workspace_id
            .clone();
        let pid = workspace::find(&f.daemon.db(), &main).unwrap().project_id;
        let tree = f
            .daemon
            .workspace_call(
                "workspace.create",
                json!({"project_id":pid,"name":"Handoff","use_worktree":true}),
            )
            .unwrap();
        let ws = tree["id"].as_str().unwrap();
        let path = Path::new(tree["path"].as_str().unwrap());
        std::fs::write(path.join("rascunho"), "preservar").unwrap();
        // Move os bots de teste para a worktree (a tela usa apenas workspaces principais).
        hub.close(&f.daemon, &main, false).unwrap();
        {
            let db = f.daemon.db();
            for bot in &f.bots[..2] {
                db.execute("UPDATE blocks SET workspace_id = ?2 WHERE id = (SELECT block_id FROM agent_threads WHERE id = ?1)", params![bot, ws]).unwrap();
                db.execute(
                    "UPDATE agent_threads SET workspace_id = ?2 WHERE id = ?1",
                    params![bot, ws],
                )
                .unwrap();
            }
        }
        // O Git deve poder recusar a operação sem perder o registro nem suas conversas.
        assert!(
            f.daemon
                .workspace_call("workspace.remove", json!({"workspace_id":ws}))
                .is_err()
        );
        assert!(workspace::find(&f.daemon.db(), ws).is_ok());
        hub.close(&f.daemon, ws, true).unwrap();
        let target = hub.session(&f.daemon, &f.bots[1]).unwrap();
        let (sender, _receiver) = mpsc::channel(1);
        target.live().commands = Some(sender);
        hub.delegate_bot(&f.daemon, &request(&f, 0, 1)).unwrap();
        let remove = json!({"workspace_id":ws,"force":true});
        let error = f
            .daemon
            .workspace_call("workspace.remove", remove.clone())
            .unwrap_err();
        assert!(format!("{error:#}").contains("active handoff"));
        assert_eq!(
            std::fs::read_to_string(path.join("rascunho")).unwrap(),
            "preservar"
        );
        assert!(workspace::find(&f.daemon.db(), ws).is_ok());
        assert!(target.finish(&f.daemon, "completed", None, None));
        hub.close(&f.daemon, ws, true).unwrap();
        f.daemon.workspace_call("workspace.remove", remove).unwrap();
        assert!(!path.exists());
        assert!(workspace::find(&f.daemon.db(), ws).is_err());
    }

    #[test]
    fn queued_prompt_survives_a_failed_drain_and_still_blocks_handoff() {
        let mut f = fixture();
        let hub = &f.daemon.agents;
        let target = hub.session(&f.daemon, &f.bots[1]).unwrap();
        for text in ["Primeira tarefa", "Mensagem enfileirada"] {
            target
                .prompt(&f.daemon, text.into(), None, vec![], false, false)
                .unwrap();
        }
        let commands = target.live().commands.take();
        f.daemon
            .db()
            .execute(
                "UPDATE agent_threads SET provider_id = 'missing' WHERE id = ?1",
                [&target.id],
            )
            .unwrap();
        assert!(target.finish(&f.daemon, "completed", None, None));
        target.drain_queue(&f.daemon);
        let live = target.live();
        assert!(live.turn.is_none());
        let queued = live.queued_prompts.front().unwrap();
        assert_eq!(queued.text, "Mensagem enfileirada");
        assert_eq!(queued.status, "start_failed");
        drop(live);
        assert!(hub.delegate_bot(&f.daemon, &request(&f, 0, 1)).is_err());
        f.daemon
            .db()
            .execute(
                "UPDATE agent_threads SET provider_id = 'test' WHERE id = ?1",
                [&target.id],
            )
            .unwrap();
        target.live().commands = commands;
        target.drain_queue(&f.daemon);
        assert!(target.live().queued_prompts.is_empty());
        let Command::Prompt { .. } = f.commands[1].try_recv().unwrap() else {
            panic!("expected first prompt")
        };
        let Command::Prompt { text, .. } = f.commands[1].try_recv().unwrap() else {
            panic!("expected queued prompt")
        };
        assert!(text.contains("Mensagem enfileirada"));
        assert!(f.commands[1].try_recv().is_err());
        assert!(hub.delegate_bot(&f.daemon, &request(&f, 0, 1)).is_err());
    }

    #[tokio::test]
    async fn handoff_keeps_the_turn_during_session_load_and_discards_replay() {
        use std::os::unix::fs::PermissionsExt;

        for started_before_load in [false, true] {
            let f = fixture();
            let hub = &f.daemon.agents;
            let target = hub.session(&f.daemon, &f.bots[1]).unwrap();
            let mock = f.dir.path().join("codex-acp");
            std::fs::write(&mock, r#"#!/usr/bin/env python3
import json, os, pathlib, sys, time
root = pathlib.Path(sys.argv[1])
def send(value):
    print(json.dumps(dict(jsonrpc='2.0', **value)), flush=True)
def message(text):
    send(dict(method='session/update', params=dict(sessionId='saved', update=dict(
        sessionUpdate='agent_message_chunk', content=dict(type='text', text=text)))))
for line in sys.stdin:
    req = json.loads(line)
    method = req['method']
    result = {}
    if method == 'initialize':
        result = dict(protocolVersion=1, agentCapabilities=dict(loadSession=True))
    elif method == 'session/load':
        # Um Codex com flux pré-configurado descartaria a definição da sessão sem o opt-in.
        assert os.environ.get('DISABLE_MCP_CONFIG_FILTERING') == 'true'
        mcp = next(m for m in req['params']['mcpServers'] if m['name'] == 'flux')
        assert mcp['args'] == ['mcp', '--thread', sys.argv[2]]
        assert len(next(e['value'] for e in mcp['env'] if e['name'] == 'FLUX_MCP_DELEGATION_KEY')) == 64
        message('historico antigo')
        (root / 'loading').touch()
        for _ in range(600):
            if (root / 'continue').exists(): break
            time.sleep(0.01)
        else: sys.exit(1)
    elif method == 'session/prompt':
        message('entrega do repasse')
        result = dict(stopReason='end_turn')
    else:
        raise ValueError(method)
    send(dict(id=req['id'], result=result))
"#).unwrap();
            std::fs::set_permissions(&mock, std::fs::Permissions::from_mode(0o700)).unwrap();
            f.daemon
                .config
                .write()
                .unwrap()
                .acp
                .providers
                .get_mut("test")
                .unwrap()
                .command = vec![
                mock.display().to_string(),
                f.dir.path().display().to_string(),
                target.id.clone(),
            ];
            f.daemon
                .db()
                .execute(
                    "UPDATE agent_threads SET acp_session_id = 'saved' WHERE id = ?1",
                    [&target.id],
                )
                .unwrap();
            target.live().commands = None;
            let req = request(&f, 0, 1);
            if started_before_load {
                hub.delegate_bot(&f.daemon, &req).unwrap();
            } else {
                // Abrir a conversa também inicia o ACP, antes de existir um turno.
                hub.history(&f.daemon, &target.id).unwrap();
            }
            tokio::time::timeout(Duration::from_secs(5), async {
                while !f.dir.path().join("loading").exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("mock não entrou em session/load");
            if started_before_load {
                assert!(
                    target.live().turn.is_some(),
                    "o load não deve retirar o turno"
                );
            } else {
                hub.delegate_bot(&f.daemon, &req).unwrap();
            }
            std::fs::write(f.dir.path().join("continue"), "").unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                while target.live().turn.is_some() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            let handoffs = history(&f.daemon.db(), &target.id).unwrap();
            assert_eq!(handoffs[0].status, "completed");
            assert_eq!(handoffs[0].output.as_deref(), Some("entrega do repasse"));
            let (chat, _) = hub.history(&f.daemon, &target.id).unwrap();
            let messages: Vec<_> = chat["events"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|event| event["kind"] == "message")
                .map(|event| event["data"]["text"].as_str().unwrap())
                .collect();
            assert_eq!(messages, ["entrega do repasse"]);
            target.live().commands = None;
        }
    }

    #[tokio::test]
    async fn handoff_completion_is_atomic_and_its_output_survives_rewind() {
        let f = fixture();
        let hub = &f.daemon.agents;
        hub.delegate_bot(&f.daemon, &request(&f, 0, 1)).unwrap();
        let target = hub.session(&f.daemon, &f.bots[1]).unwrap();
        {
            let mut live = target.live();
            target.event(
                &f.daemon,
                &mut live,
                "message",
                json!({"text":"Resultado "}),
            );
            live.turn.as_mut().unwrap().answer = "Resultado preservado".into();
            live.chunk = Some(("message", "preservado".into()));
        }
        f.daemon
            .db()
            .execute_batch(
                "CREATE TRIGGER fail_handoff_finish BEFORE INSERT ON agent_events
             WHEN json_extract(NEW.payload, '$.text') = 'preservado'
             BEGIN SELECT RAISE(ABORT, 'falha simulada'); END;",
            )
            .unwrap();
        assert!(!target.finish(&f.daemon, "completed", None, None));
        {
            let db = f.daemon.db();
            let status: String = db
                .query_row(
                    "SELECT status FROM agent_turns WHERE thread_id = ?1",
                    [&target.id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(status, "running");
            assert_eq!(history(&db, &f.bots[0]).unwrap()[0].status, "running");
            assert!(ensure_available(&db, &f.bots[0]).is_err());
            db.execute_batch("DROP TRIGGER fail_handoff_finish;")
                .unwrap();
        }
        assert!(!target.finish(&f.daemon, "error", Some("não sobrescrever".into()), None));
        tokio::time::timeout(Duration::from_secs(3), async {
            while target.live().turn.is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        {
            let reopened = db::open(&f.dir.path().join("flux.db")).unwrap();
            let mut query = reopened
                .prepare(
                    "SELECT json_extract(payload, '$.text') FROM agent_events
                 WHERE thread_id = ?1 AND kind = 'message' ORDER BY id",
                )
                .unwrap();
            let chunks = query
                .query_map([&target.id], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            assert_eq!(chunks, ["Resultado ", "preservado"]);
        }
        target.rewind(&f.daemon, 1, None).unwrap();
        let db = f.daemon.db();
        let turn_id: Option<String> = db
            .query_row("SELECT turn_id FROM bot_delegations", [], |r| r.get(0))
            .unwrap();
        assert!(turn_id.is_none());
        for bot in &f.bots[..2] {
            let runs = history(&db, bot).unwrap();
            assert_eq!(runs[0].status, "completed");
            assert_eq!(runs[0].output.as_deref(), Some("Resultado preservado"));
        }
    }

    #[test]
    fn handoff_recovery_preserves_legacy_terminal_results() {
        let f = fixture();
        let hub = &f.daemon.agents;
        let completed = hub.session(&f.daemon, &f.bots[2]).unwrap();
        hub.delegate_bot(&f.daemon, &request(&f, 0, 2)).unwrap();
        completed.live().turn.as_mut().unwrap().answer = "Entrega anterior".into();
        assert!(completed.finish(&f.daemon, "completed", None, None));

        hub.delegate_bot(&f.daemon, &request(&f, 0, 1)).unwrap();
        // Simula o daemon anterior parando entre atualizar o turno e finalizar o repasse.
        let target = hub.session(&f.daemon, &f.bots[1]).unwrap();
        let live = target.live();
        target.store(
            &f.daemon,
            &live,
            "error",
            &json!({"message":"Provedor indisponível"}),
        );
        drop(live);
        {
            let db = f.daemon.db();
            db.execute("UPDATE agent_turns SET status = 'error', assistant_text = 'Resposta parcial' WHERE thread_id = ?1", [&target.id]).unwrap();
            db.execute_batch(
                "ALTER TABLE bot_delegations DROP COLUMN proposal_workspace; ALTER TABLE bot_delegations DROP COLUMN proposal_mode; DROP INDEX bot_delegations_request_key; ALTER TABLE bot_delegations DROP COLUMN request_key; ALTER TABLE bot_delegations DROP COLUMN output; PRAGMA user_version = 9;",
            )
            .unwrap();
        }
        let db = db::open(&f.dir.path().join("flux.db")).unwrap();
        assert!(ensure_available(&db, &f.bots[0]).is_ok());
        db.execute("DELETE FROM agent_turns", []).unwrap();
        let errors = history(&db, &f.bots[1]).unwrap();
        assert_eq!(errors[0].status, "error");
        assert_eq!(errors[0].error.as_deref(), Some("Provedor indisponível"));
        assert_eq!(errors[0].output.as_deref(), Some("Resposta parcial"));
        let deliveries = history(&db, &f.bots[2]).unwrap();
        assert_eq!(deliveries[0].status, "completed");
        assert_eq!(deliveries[0].output.as_deref(), Some("Entrega anterior"));
    }

    #[test]
    fn handoff_blocks_cycles_edits_prompts_routines_and_followups_until_cancelled() {
        let f = fixture();
        let hub = &f.daemon.agents;
        hub.delegate_bot(&f.daemon, &request(&f, 0, 1)).unwrap();
        for (source, target) in [(1, 0), (1, 2), (2, 0), (2, 1)] {
            assert!(
                hub.delegate_bot(&f.daemon, &request(&f, source, target))
                    .is_err()
            );
        }
        for bot in &f.bots[..2] {
            for (method, extras) in [
                ("acp.prompt", json!({"text":"Outra tarefa"})),
                ("acp.set_mode", json!({"mode":"autonomous"})),
                (
                    "acp.set_config",
                    json!({"config_id":"model","value":"other"}),
                ),
                ("acp.thread_new_session", json!({})),
                ("acp.thread_rewind", json!({"turn":1})),
                ("acp.thread_delete", json!({})),
                (
                    "acp.bot_update",
                    json!({"name":"Outro","role":"","instructions":"x","memory":""}),
                ),
            ] {
                let mut p = extras;
                p["thread_id"] = json!(bot);
                assert!(hub.call(&f.daemon, method, p).is_err(), "{method}");
            }
            let work = hub.bot_work_action(&f.daemon,json!({"thread_id":bot,"action":"routine_save","name":"Rotina","prompt":"x","minute_of_day":0})).unwrap();
            assert!(
                hub.bot_work_action(
                    &f.daemon,
                    json!({"thread_id":bot,"action":"run","id":work["routines"][0]["id"]})
                )
                .is_err()
            );
            assert!(
                hub.create_followup_task(
                    &f.daemon,
                    json!({"parent_thread_id":bot,"prompt":"x","use_worktree":true})
                )
                .is_err()
            );
        }
        let target = hub.session(&f.daemon, &f.bots[1]).unwrap();
        assert!(hub.close(&f.daemon, &target.workspace_id, false).is_err());
        assert!(hub.close(&f.daemon, &target.workspace_id, true).is_err());
        // Protege cascatas mesmo após a checagem de fechamento do proprietário.
        assert!(
            f.daemon
                .db()
                .execute(
                    "DELETE FROM workspaces WHERE id = ?1",
                    [&target.workspace_id]
                )
                .is_err()
        );
        assert!(target.live().turn.is_some());
        target.finish(&f.daemon, "cancelled", None, None);
        assert_eq!(
            history(&f.daemon.db(), &f.bots[0]).unwrap()[0].status,
            "cancelled"
        );
        assert!(ensure_available(&f.daemon.db(), &f.bots[0]).is_ok());
    }

    #[test]
    fn handoff_ignores_prior_session_approvals() {
        let f = fixture();
        let hub = &f.daemon.agents;
        let target = hub.session(&f.daemon, &f.bots[1]).unwrap();
        target.live().allowed.insert("Execute:Rodar comando".into());
        hub.delegate_bot(&f.daemon, &request(&f, 0, 1)).unwrap();
        let permission: RequestPermissionRequest = serde_json::from_value(json!({
            "sessionId":"test", "toolCall":{"toolCallId":"1","title":"Rodar comando","kind":"execute"},"options":[]
        })).unwrap();
        let generation = target.live().generation;
        let Decision::Wait(mut reply) =
            target.ask(&f.daemon, &permission, f.dir.path(), generation)
        else {
            panic!("old grant leaked")
        };
        for bot in &f.bots[..2] {
            assert_eq!(
                history(&f.daemon.db(), bot).unwrap()[0].status,
                "waiting_approval"
            );
        }
        let request = *target.live().pending.keys().next().unwrap();
        target
            .resolve(&f.daemon, request, Answer::ApproveSession)
            .unwrap();
        assert_eq!(reply.try_recv().unwrap(), true);
        assert_eq!(
            history(&f.daemon.db(), &f.bots[0]).unwrap()[0].status,
            "running"
        );
        assert!(matches!(
            target.ask(&f.daemon, &permission, f.dir.path(), generation),
            Decision::Wait(_)
        ));
    }

    #[test]
    fn handoff_retry_is_idempotent_during_execution_after_completion_and_on_disk() {
        let mut f = fixture();
        let hub = &f.daemon.agents;
        let p = request(&f, 0, 1);
        hub.delegate_bot(&f.daemon, &p).unwrap();
        hub.delegate_bot(&f.daemon, &p).unwrap();
        let target = hub.session(&f.daemon, &f.bots[1]).unwrap();
        assert!(target.finish(&f.daemon, "completed", None, None));
        hub.delegate_bot(&f.daemon, &p).unwrap();
        let mut different = p.clone();
        different["task"] = json!("Outra tarefa");
        assert!(hub.delegate_bot(&f.daemon, &different).is_err());
        assert!(matches!(
            f.commands[1].try_recv().unwrap(),
            Command::Prompt { .. }
        ));
        assert!(f.commands[1].try_recv().is_err());
        let restarted = Daemon::new(
            Paths {
                config: f.daemon.paths.config.clone(),
                scrollback: f.daemon.paths.scrollback.clone(),
                runtime: f.daemon.paths.runtime.clone(),
                worktrees: f.daemon.paths.worktrees.clone(),
            },
            Config::default(),
            db::open(&f.dir.path().join("flux.db")).unwrap(),
        );
        restarted.agents.delegate_bot(&restarted, &p).unwrap();
        assert_eq!(history(&restarted.db(), &f.bots[1]).unwrap().len(), 1);
        assert_eq!(
            restarted
                .db()
                .query_row("SELECT COUNT(*) FROM agent_turns", [], |r| r
                    .get::<_, u32>(0))
                .unwrap(),
            1
        );
    }

    #[test]
    fn owner_reservation_blocks_new_handoffs_until_released() {
        let f = fixture();
        let hub = &f.daemon.agents;
        let ws_id = hub
            .session(&f.daemon, &f.bots[0])
            .unwrap()
            .workspace_id
            .clone();
        let pid = workspace::find(&f.daemon.db(), &ws_id).unwrap().project_id;
        for owner in [ws_id, pid] {
            let guard = hub.reserve_owner_removal(&f.daemon, &owner).unwrap();
            assert!(
                hub.delegate_bot(&f.daemon, &request(&f, 0, 1))
                    .unwrap_err()
                    .to_string()
                    .contains("being removed")
            );
            drop(guard);
        }
        hub.delegate_bot(&f.daemon, &request(&f, 0, 1)).unwrap();
    }

    #[derive(Clone, Copy, Debug)]
    enum ParentChange {
        Handoff,
        KeyExpired,
        KeyReplaced,
        Generation,
        Session,
        Mode,
        PersistedMode,
    }

    #[tokio::test]
    async fn handoff_winning_against_subagent_creation_cleans_the_new_git_worktree() {
        check_worktree_admission(ParentChange::Handoff).await;
    }

    #[tokio::test]
    async fn subagent_revalidates_mcp_session_and_permission_before_claiming_worktree() {
        for change in [
            ParentChange::KeyExpired,
            ParentChange::KeyReplaced,
            ParentChange::Generation,
            ParentChange::Session,
            ParentChange::Mode,
            ParentChange::PersistedMode,
        ] {
            check_worktree_admission(change).await;
        }
    }

    async fn check_worktree_admission(change: ParentChange) {
        let f = fixture();
        let repo = f.dir.path().join("repo");
        for args in [
            &["init", "-q"][..],
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.org",
                "commit",
                "-qm",
                "init",
                "--allow-empty",
            ],
        ] {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(&repo)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        // O hook pausa o Git depois de criar a worktree, mas antes de registrar o filho.
        use std::os::unix::fs::PermissionsExt;
        let git_dir = repo.join(".git");
        let hook = git_dir.join("hooks/post-checkout");
        std::fs::write(
            &hook,
            r#"#!/bin/sh
common=$(git rev-parse --path-format=absolute --git-common-dir) || exit 1
touch "$common/tree-ready"
for i in $(seq 1 500); do
    [ ! -e "$common/continue" ] || exit 0
    sleep 0.01
done
exit 1
"#,
        )
        .unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o700)).unwrap();
        let daemon = f.daemon.clone();
        let mut params = json!({"parent_thread_id":f.bots[0],"provider":"test","task":"x","isolation":"worktree","mode":"async"});
        let parent = daemon.agents.session(&daemon, &f.bots[0]).unwrap();
        if matches!(change, ParentChange::Mode) {
            parent
                .set_mode(&f.daemon, PermissionMode::Autonomous)
                .unwrap();
        }
        let generation = parent.live().generation;
        let lease = parent.bind_mcp_delegation(generation).unwrap();
        params["mcp_delegation_key"] = json!(lease.0);
        let admission = daemon.agents.authenticate_mcp_delegation(&params).unwrap();
        params.as_object_mut().unwrap().remove("mcp_delegation_key");
        let building = tokio::spawn(async move {
            daemon
                .agents
                .delegate_task(&daemon, params, Some(admission))
                .await
        });
        tokio::time::timeout(Duration::from_secs(4), async {
            while !git_dir.join("tree-ready").is_file() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let mut replacement_lease = None;
        let mut lease = Some(lease);
        let expected = match change {
            ParentChange::Handoff => {
                f.daemon
                    .agents
                    .delegate_bot(&f.daemon, &request(&f, 0, 1))
                    .unwrap();
                "active handoff"
            }
            ParentChange::KeyExpired => {
                drop(lease.take());
                "requires an authenticated session"
            }
            ParentChange::KeyReplaced => {
                replacement_lease = Some(parent.bind_mcp_delegation(generation).unwrap());
                "requires an authenticated session"
            }
            ParentChange::Generation => {
                f.daemon.agents.restart_when_idle(&parent.id);
                "session replaced"
            }
            ParentChange::Session => {
                f.daemon
                    .agents
                    .close(&f.daemon, &parent.workspace_id, false)
                    .unwrap();
                let current = f.daemon.agents.session(&f.daemon, &parent.id).unwrap();
                assert!(!Arc::ptr_eq(&current, &parent));
                "session replaced"
            }
            ParentChange::Mode => {
                parent.set_mode(&f.daemon, PermissionMode::Ask).unwrap();
                "permission mode changed"
            }
            ParentChange::PersistedMode => {
                f.daemon
                    .db()
                    .execute(
                        "UPDATE agent_threads SET permission_mode = 'auto_edit' WHERE id = ?1",
                        [&parent.id],
                    )
                    .unwrap();
                "permission mode changed"
            }
        };
        std::fs::write(git_dir.join("continue"), "").unwrap();
        let err = building.await.unwrap().unwrap_err();
        assert!(err.to_string().contains(expected), "{change:?}: {err:#}");
        drop((lease, replacement_lease));
        let children: i64 = f
            .daemon
            .db()
            .query_row("SELECT count(*) FROM subagents", [], |row| row.get(0))
            .unwrap();
        assert_eq!(children, 0);
        let listed = std::process::Command::new("git")
            .args(["worktree", "list", "--porcelain"])
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(listed.status.success());
        assert_eq!(
            String::from_utf8_lossy(&listed.stdout)
                .lines()
                .filter(|line| line.starts_with("worktree "))
                .count(),
            1
        );
        assert_eq!(
            std::fs::read_dir(&f.daemon.paths.worktrees)
                .unwrap()
                .count(),
            0
        );
    }

    #[test]
    fn handoff_claim_is_exclusive_for_simultaneous_and_opposite_requests() {
        for opposite in [false, true] {
            let f = fixture();
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let mut workers = vec![];
            for (source, target) in [(0, 1), if opposite { (1, 0) } else { (2, 1) }] {
                let daemon = f.daemon.clone();
                let params = request(&f, source, target);
                let barrier = barrier.clone();
                workers.push(std::thread::spawn(move || {
                    barrier.wait();
                    daemon.agents.delegate_bot(&daemon, &params).is_ok()
                }));
            }
            assert_eq!(
                workers
                    .into_iter()
                    .map(|w| usize::from(w.join().unwrap()))
                    .sum::<usize>(),
                1
            );
            let count: u32 = f
                .daemon
                .db()
                .query_row(
                    "SELECT COUNT(*) FROM bot_delegations WHERE status = 'running'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(count, 1);
        }
    }

    #[tokio::test]
    async fn handoff_retries_recording_a_failure_before_turn_creation() {
        let mut f = fixture();
        {
            let db = f.daemon.db();
            db.execute_batch("CREATE TRIGGER fail_new_turn BEFORE INSERT ON agent_turns BEGIN SELECT RAISE(ABORT, 'turn insert'); END;
                CREATE TRIGGER fail_terminal BEFORE UPDATE OF status ON bot_delegations BEGIN SELECT RAISE(ABORT, 'terminal update'); END;").unwrap();
        }
        let request = request(&f, 0, 1);
        f.daemon.agents.delegate_bot(&f.daemon, &request).unwrap();
        {
            let db = f.daemon.db();
            assert!(ensure_available(&db, &f.bots[0]).is_err());
            db.execute_batch("DROP TRIGGER fail_new_turn; DROP TRIGGER fail_terminal;")
                .unwrap();
        }
        tokio::time::timeout(Duration::from_secs(3), async {
            while ensure_available(&f.daemon.db(), &f.bots[0]).is_err() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        f.daemon.agents.delegate_bot(&f.daemon, &request).unwrap();
        let runs = history(&f.daemon.db(), &f.bots[0]).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, "error");
        assert!(runs[0].error.as_deref().unwrap().contains("turn insert"));
        assert!(f.commands[1].try_recv().is_err());
    }

    #[test]
    fn restart_recovers_orphan_followups_without_replaying_or_blocking_handoffs() {
        let f = fixture();
        let parent = f.daemon.agents.session(&f.daemon, &f.bots[0]).unwrap();
        let mut tasks = Vec::new();
        for (name, status, turn_status) in [
            ("reserved", "running", None),
            ("in-flight", "running", Some("running")),
            ("done", "running", Some("completed")),
            ("queued", "waiting", None),
        ] {
            let child = create(
                &f.daemon,
                Create {
                    workspace_id: parent.workspace_id.clone(),
                    mode: Some(PermissionMode::Ask),
                    provider_id: Some("test".into()),
                },
            )
            .unwrap();
            if let Some(turn_status) = turn_status {
                f.daemon.db().execute(
                    "INSERT INTO agent_turns (id, thread_id, turn_number, user_prompt, assistant_text,
                     status, started_at, finished_at) VALUES (?1, ?2, 1, 'prompt', 'entrega', ?3, 1, ?4)",
                    params![new_id("turn"), child.id, turn_status, (turn_status == "completed").then_some(2)],
                ).unwrap();
            }
            tasks.push(FollowupTask {
                id: name.into(),
                parent_thread_id: if name == "queued" {
                    f.bots[2].clone()
                } else {
                    parent.id.clone()
                },
                thread_id: child.id,
                workspace_id: child.workspace_id,
                title: name.into(),
                prompt: "prompt".into(),
                status: status.into(),
                use_worktree: false,
                hidden: false,
                include_memory: false,
                memory_explicit_projects_only: false,
                summary: None,
                created_at: 1,
                finished_at: None,
            });
        }
        f.daemon
            .agents
            .followups
            .lock()
            .unwrap()
            .extend(tasks.iter().map(|task| (task.id.clone(), task.clone())));
        f.daemon.agents.persist_followups(&f.daemon);
        let restarted = Daemon::new(
            Paths {
                config: f.daemon.paths.config.clone(),
                scrollback: f.daemon.paths.scrollback.clone(),
                runtime: f.daemon.paths.runtime.clone(),
                worktrees: f.daemon.paths.worktrees.clone(),
            },
            Config::default(),
            db::open(&f.dir.path().join("flux.db")).unwrap(),
        );
        let recovered = restarted.agents.followups_snapshot(&restarted);
        for name in ["reserved", "in-flight"] {
            let task = recovered.iter().find(|task| task.id == name).unwrap();
            assert_eq!(task.status, "failed");
            assert!(task.hidden && task.finished_at.is_some());
            assert_eq!(
                task.summary.as_deref(),
                Some(tr!(
                    "Interrompido pelo reinício do daemon",
                    "Interrupted by a daemon restart"
                ))
            );
        }
        let done = recovered.iter().find(|task| task.id == "done").unwrap();
        assert_eq!(done.status, "completed");
        assert_eq!(done.summary.as_deref(), Some("entrega"));
        assert_eq!(done.finished_at, Some(2));
        assert!(recovered.contains(&tasks[3]));
        let turn_count: i64 = restarted
            .db()
            .query_row("SELECT count(*) FROM agent_turns", [], |row| row.get(0))
            .unwrap();
        assert_eq!(turn_count, 2);
        let (sender, mut receiver) = mpsc::channel(1);
        restarted
            .agents
            .session(&restarted, &f.bots[1])
            .unwrap()
            .live()
            .commands = Some(sender);
        assert!(
            restarted
                .agents
                .delegate_bot(&restarted, &request(&f, 2, 1))
                .is_err()
        );
        restarted
            .agents
            .delegate_bot(&restarted, &request(&f, 0, 1))
            .unwrap();
        assert!(matches!(
            receiver.try_recv().unwrap(),
            Command::Prompt { .. }
        ));
    }

    #[test]
    fn handoff_failure_and_restart_release_reservations_without_replay() {
        let mut f = fixture();
        f.daemon.config.write().unwrap().acp.reserve = Some(crate::config::Reserve {
            provider: "test".into(),
            model: Some("backup".into()),
        });
        f.commands.remove(1); // Fecha o receptor: falha ao enviar o prompt.
        assert!(
            f.daemon
                .agents
                .delegate_bot(&f.daemon, &request(&f, 0, 1))
                .is_ok()
        );
        assert_eq!(
            history(&f.daemon.db(), &f.bots[0]).unwrap()[0].status,
            "error"
        );
        let turn_status: String = f.daemon.db().query_row(
            "SELECT t.status FROM agent_turns t JOIN bot_delegations d ON d.turn_id = t.id WHERE d.source_thread_id = ?1",
            [&f.bots[0]], |r| r.get(0),
        ).unwrap();
        assert_eq!(turn_status, "error");
        assert!(ensure_available(&f.daemon.db(), &f.bots[0]).is_ok());
        let target = f.daemon.agents.session(&f.daemon, &f.bots[1]).unwrap();
        assert!(target.live().last_prompt.is_none());
        target.fail_over(&f.daemon, &agent_client_protocol::Error::internal_error());
        assert!(target.live().queued_prompts.is_empty());
        // Outro destinatário continua disponível. Reinício interrompe, não reenvia.
        f.daemon
            .agents
            .delegate_bot(&f.daemon, &request(&f, 0, 2))
            .unwrap();
        let reopened = db::open(&f.dir.path().join("flux.db")).unwrap();
        let runs = history(&reopened, &f.bots[0]).unwrap();
        assert_eq!(runs[0].status, "interrupted");
        assert!(runs[0].error.as_deref().unwrap().contains("reiniciado"));
        assert!(ensure_available(&reopened, &f.bots[0]).is_ok());
        assert_eq!(runs.len(), 2);
    }
}
