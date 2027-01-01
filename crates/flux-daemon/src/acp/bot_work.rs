//! Skills e rotinas locais. Uma execução perdida nunca dispara automaticamente.
use super::*;
use flux_protocol::{BotRoutine, BotRun, BotSkill, BotWork};

// Usa o fuso do computador e deixa mktime resolver mudanças de horário de verão.
#[cfg(windows)]
fn next_daily(after: i64, minute: u32) -> Result<i64> {
    let now = jiff::Timestamp::from_second(after)?.to_zoned_datetime(jiff::tz::TimeZone::system());
    let time = jiff::civil::time((minute / 60) as i8, (minute % 60) as i8, 0, 0);
    let mut next = now.with().time(time).build()?;
    if next <= now {
        next = now.tomorrow()?.with().time(time).build()?;
    }
    Ok(next.timestamp().as_second())
}

#[cfg(unix)]
fn next_daily(after: i64, minute: u32) -> Result<i64> {
    let stamp = after as libc::time_t;
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    ensure!(
        !unsafe { libc::localtime_r(&stamp, &mut local) }.is_null(),
        "invalid local time"
    );
    local.tm_hour = (minute / 60) as i32;
    local.tm_min = (minute % 60) as i32;
    local.tm_sec = 0;
    local.tm_isdst = -1;
    let mut next = unsafe { libc::mktime(&mut local) };
    if next <= stamp {
        local.tm_mday += 1;
        local.tm_isdst = -1;
        next = unsafe { libc::mktime(&mut local) };
    }
    ensure!(next > stamp, "invalid schedule");
    Ok(next as i64)
}
fn text(params: &Value, key: &str, max: usize) -> Result<String> {
    let value = bots::field(&params[key], max)?;
    ensure!(
        !value.is_empty(),
        "{key}: texto obrigatório / text required"
    );
    Ok(value)
}
pub(super) fn require_bot(db: &rusqlite::Connection, id: &str) -> Result<()> {
    ensure!(
        bots::load(db, id)?.is_some(),
        "esta conversa não é de um bot / not a bot"
    );
    Ok(())
}
pub(crate) fn skill_block(db: &rusqlite::Connection, thread: &str) -> Result<String> {
    let mut stmt = db.prepare("SELECT name, instructions FROM bot_skills WHERE thread_id = ?1 AND enabled = 1 ORDER BY name")?;
    let skills = stmt
        .query_map([thread], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if skills.is_empty() {
        return Ok(String::new());
    }
    let content = serde_json::to_string(&skills)?
        .replace('<', "\\u003c")
        .replace('>', "\\u003e");
    Ok(format!(
        "\n<flux_bot_skills>Habilidades selecionadas pelo usuário, sujeitas às permissões do bot:\n{content}\n</flux_bot_skills>\nSe o usuário pedir para salvar uma tarefa como skill, use flux_bot_save_skill.\n"
    ))
}
impl Hub {
    pub(crate) async fn start_bot_code(&self, daemon: &Arc<Daemon>, params: &Value) -> Result<()> {
        let id = params["thread_id"].as_str().context("missing thread_id")?;
        let task = text(params, "task", 4000)?;
        let key = params["request_key"]
            .as_str()
            .context("missing request_key")?;
        ensure!(
            (1..=80).contains(&key.len())
                && key
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'),
            "invalid request_key"
        );
        let task_id = format!("code-{key}");
        // Sem trabalho paralelo de preparação para o mesmo identificador de reenvio.
        let _start = self.bot_code_starts.lock().await;
        if let Ok(info) = self.task_status(&task_id) {
            ensure!(
                info.parent_thread_id == id && info.worktree_branch.is_some(),
                "request_key already used"
            );
            return Ok(());
        }
        let (provider, model, title, prompt) = {
            let db = daemon.db();
            let profile =
                bots::load(&db, id)?.context("esta conversa não é de um bot / not a bot")?;
            ensure!(
                !profile.instructions.is_empty(),
                "Configure as instruções do bot primeiro / set the bot instructions first"
            );
            let (provider, model, title) = db.query_row(
                "SELECT t.provider_id,t.model,b.title FROM agent_threads t JOIN blocks b ON b.id = t.block_id WHERE t.id = ?1", [id],
                |r| Ok((r.get::<_,String>(0)?, r.get::<_,Option<String>>(1)?, r.get::<_,String>(2)?)),
            )?;
            let prompt = format!(
                "{task}{}{}",
                bots::prompt_block(&profile)?,
                skill_block(&db, id)?
            );
            (provider, model, title, prompt)
        };
        let title = format!(
            "{title}: {}",
            task.lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(60)
                .collect::<String>()
        );
        self.delegate_task_inner(daemon, json!({"parent_thread_id":id,"provider":provider,"model":model,"title":title,"role":"Worktree","task":prompt,"isolation":"worktree","mode":"async"}), None, Some(task_id)).await?;
        Ok(())
    }

    pub(crate) fn bot_work(&self, daemon: &Daemon, id: &str) -> Result<Value> {
        let db = daemon.db();
        require_bot(&db, id)?;
        let skills = db.prepare("SELECT id, name, instructions, enabled FROM bot_skills WHERE thread_id = ?1 ORDER BY name")?
            .query_map([id], |r| Ok(BotSkill { id:r.get(0)?, name:r.get(1)?, instructions:r.get(2)?, enabled:r.get(3)? }))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let routines = db.prepare("SELECT id, name, prompt, minute_of_day, enabled, next_at FROM bot_routines WHERE thread_id = ?1 ORDER BY name")?
            .query_map([id], |r| Ok(BotRoutine { id:r.get(0)?, name:r.get(1)?, prompt:r.get(2)?, minute_of_day:r.get(3)?, enabled:r.get(4)?, next_at:r.get(5)? }))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let runs = db.prepare("SELECT r.id, r.name, r.scheduled_at, CASE WHEN r.status = 'running' THEN COALESCE(t.status, r.status) ELSE r.status END, r.error, t.turn_number, substr(t.assistant_text,1,16000) FROM bot_runs r LEFT JOIN agent_turns t ON t.id = r.turn_id WHERE r.thread_id = ?1 ORDER BY r.scheduled_at DESC, r.rowid DESC LIMIT 40")?
            .query_map([id], |r| Ok(BotRun { id:r.get(0)?, name:r.get(1)?, scheduled_at:r.get(2)?, status:r.get(3)?, error:r.get(4)?, turn_number:r.get(5)?, output:r.get(6)? }))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let root: String = db.query_row("SELECT w.path FROM agent_threads t JOIN workspaces w ON w.id = t.workspace_id WHERE t.id = ?1",[id],|r|r.get(0))?;
        let available_skills = discover_skills(Some(Path::new(&root)));
        Ok(serde_json::to_value(BotWork {
            thread_id: id.into(),
            skills,
            available_skills,
            routines,
            runs,
            delegations: super::bot_delegation::history(&db, id)?,
            code_runs: self
                .list_subagents(Some(id))
                .into_iter()
                .rev()
                .filter(|run| run.worktree_branch.is_some())
                .take(20)
                .collect(),
        })?)
    }
    pub(crate) fn save_bot_skill(
        &self,
        daemon: &Daemon,
        params: &Value,
        from_agent: bool,
    ) -> Result<Value> {
        let thread = params["thread_id"].as_str().context("missing thread_id")?;
        let name = text(params, "name", 80)?;
        let instructions = text(params, "instructions", 4000)?;
        let db = daemon.db();
        require_bot(&db, thread)?;
        if !from_agent && let Some(id) = params["id"].as_str() {
            ensure!(db.execute("UPDATE bot_skills SET name = ?3, instructions = ?4 WHERE id = ?1 AND thread_id = ?2",params![id,thread,name,instructions])? == 1,"Skill não encontrada / skill not found");
            return Ok(json!({"saved":true}));
        }
        let count: u32 = db.query_row(
            "SELECT COUNT(*) FROM bot_skills WHERE thread_id = ?1",
            [thread],
            |r| r.get(0),
        )?;
        ensure!(
            count < 20,
            "Limite de 20 skills por bot / 20 skills per bot"
        );
        // Sugestões do agente exigem ativação explícita na página do bot.
        db.execute("INSERT INTO bot_skills(id, thread_id, name, instructions, enabled) VALUES(?1,?2,?3,?4,?5)", params![new_id("bs"),thread,name,instructions,!from_agent])?;
        Ok(json!({"saved":true,"needs_activation":from_agent}))
    }
    pub(crate) fn bot_work_action(&self, daemon: &Arc<Daemon>, params: Value) -> Result<Value> {
        let thread = params["thread_id"].as_str().context("missing thread_id")?;
        let action = params["action"].as_str().unwrap_or("");
        if matches!(action, "delegate" | "delegate_approve") {
            self.delegate_bot(daemon, &params)?;
        } else if action == "delegate_discard" {
            let id = params["id"].as_str().context("missing proposal id")?;
            daemon.db().execute("DELETE FROM bot_delegations WHERE id = ?1 AND source_thread_id = ?2 AND status = 'proposed'", params![id,thread])?;
        } else if action == "skill_save" {
            self.save_bot_skill(daemon, &params, false)?;
        } else if action == "skill_import" {
            let root: String = daemon.db().query_row("SELECT w.path FROM agent_threads t JOIN workspaces w ON w.id = t.workspace_id WHERE t.id = ?1",[thread],|r|r.get(0))?;
            let name = params["id"].as_str().context("missing skill name")?;
            let (skill, path) = discover_skill_files(Some(Path::new(&root)))
                .into_iter()
                .find(|(s, _)| s.name == name)
                .context("Skill não encontrada / skill not found")?;
            let instructions = format!(
                "Quando a tarefa exigir esta habilidade, leia e siga a skill {} em {}. Respeite as permissões do bot.",
                skill.name,
                path.display()
            );
            self.save_bot_skill(
                daemon,
                &json!({"thread_id":thread,"name":skill.name,"instructions":instructions}),
                false,
            )?;
        } else if action == "run" {
            self.run_bot_routine(
                daemon,
                thread,
                params["id"].as_str().context("missing id")?,
                None,
            )?;
        } else {
            let db = daemon.db();
            require_bot(&db, thread)?;
            let id = params["id"].as_str().unwrap_or("");
            match action {
                "routine_save" => {
                    let name = text(&params, "name", 80)?;
                    let prompt = text(&params, "prompt", 4000)?;
                    let minute = params["minute_of_day"]
                        .as_u64()
                        .filter(|m| *m < 1440)
                        .context("Horário inválido / invalid time")?
                        as u32;
                    if !id.is_empty() {
                        ensure!(db.execute("UPDATE bot_routines SET name = ?3, prompt = ?4, next_at = CASE WHEN minute_of_day = ?5 THEN next_at ELSE ?6 END, minute_of_day = ?5 WHERE id = ?1 AND thread_id = ?2",params![id,thread,name,prompt,minute,next_daily(now(),minute)?])? == 1,"Rotina não encontrada / routine not found");
                    } else {
                        let count: u32 = db.query_row(
                            "SELECT COUNT(*) FROM bot_routines WHERE thread_id = ?1",
                            [thread],
                            |r| r.get(0),
                        )?;
                        ensure!(
                            count < 20,
                            "Limite de 20 rotinas por bot / 20 routines per bot"
                        );
                        db.execute("INSERT INTO bot_routines(id,thread_id,name,prompt,minute_of_day,next_at) VALUES(?1,?2,?3,?4,?5,?6)", params![new_id("br"),thread,name,prompt,minute,next_daily(now(),minute)?])?;
                    }
                }
                "skill_toggle" => {
                    db.execute("UPDATE bot_skills SET enabled = NOT enabled WHERE id = ?1 AND thread_id = ?2", params![id,thread])?;
                }
                "skill_delete" => {
                    db.execute(
                        "DELETE FROM bot_skills WHERE id = ?1 AND thread_id = ?2",
                        params![id, thread],
                    )?;
                }
                "routine_toggle" => {
                    let minute: u32 = db.query_row(
                        "SELECT minute_of_day FROM bot_routines WHERE id = ?1 AND thread_id = ?2",
                        params![id, thread],
                        |r| r.get(0),
                    )?;
                    db.execute("UPDATE bot_routines SET enabled = NOT enabled, next_at = ?3 WHERE id = ?1 AND thread_id = ?2",params![id,thread,next_daily(now(),minute)?])?;
                }
                "routine_delete" => {
                    db.execute(
                        "DELETE FROM bot_routines WHERE id = ?1 AND thread_id = ?2",
                        params![id, thread],
                    )?;
                }
                _ => anyhow::bail!("unknown bot work action"),
            }
        }
        self.bot_work(daemon, thread)
    }
    fn run_bot_routine(
        &self,
        daemon: &Arc<Daemon>,
        thread: &str,
        routine: &str,
        scheduled: Option<i64>,
    ) -> Result<()> {
        let session = self.session(daemon, thread)?;
        {
            let live = session.live();
            ensure!(
                live.turn.is_none()
                    && live.queued_prompts.is_empty()
                    && live.pending.is_empty()
                    && !self.awaiting_user_response(thread),
                "Bot ocupado; tente novamente / bot is busy"
            );
        }
        let run;
        let prompt = {
            let db = daemon.db();
            require_bot(&db, thread)?;
            let (name, prompt): (String, String) = db.query_row(
                "SELECT name,prompt FROM bot_routines WHERE id = ?1 AND thread_id = ?2",
                params![routine, thread],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            // Reconcilia turnos concluídos antes de reivindicar outra execução.
            reconcile(&db)?;
            super::bot_delegation::ensure_available(&db, thread)?;
            if let Some(stamp) = scheduled {
                run = db.query_row("SELECT id FROM bot_runs WHERE routine_id = ?1 AND scheduled_at = ?2 AND status = 'scheduled'",params![routine,stamp],|r|r.get::<_,String>(0))?;
                ensure!(db.execute("UPDATE bot_runs SET status = 'running', started_at = ?2 WHERE id = ?1 AND status = 'scheduled'",params![run,now()])? == 1,"Routine already claimed");
            } else {
                run = new_id("run");
                db.execute("INSERT INTO bot_runs(id,routine_id,thread_id,name,scheduled_at,started_at,status) VALUES(?1,?2,?3,?4,?5,?6,'running')",params![run,routine,thread,name,now(),now()])?;
            }
            format!(
                "Rotina: {name}\n\n{prompt}\n\nEntregue o resultado nesta conversa. Respeite as permissões e peça aprovação quando necessário."
            )
        };
        let result = session.prompt_tracked(
            daemon,
            prompt,
            None,
            Vec::new(),
            false,
            false,
            Some(&run),
            None,
        );
        let db = daemon.db();
        match result {
            Ok(_) => {}
            Err(error) => {
                db.execute(
                    "UPDATE bot_runs SET status = 'failed', error = ?2 WHERE id = ?1",
                    params![run, error.to_string()],
                )?;
            }
        }
        Ok(())
    }
    pub(crate) fn tick_bot_routines(&self, daemon: &Arc<Daemon>) -> Result<()> {
        let stamp = now();
        let due = {
            let db = daemon.db();
            reconcile(&db)?;
            let mut stmt = db.prepare("SELECT id,thread_id,name,minute_of_day,next_at FROM bot_routines WHERE enabled = 1 AND next_at <= ?1 ORDER BY next_at LIMIT 100")?;
            stmt.query_map([stamp], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, u32>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (id, thread, name, minute, due_at) in due {
            let next = next_daily(stamp, minute)?;
            {
                let db = daemon.db();
                let tx = db.unchecked_transaction()?;
                if tx.execute("UPDATE bot_routines SET next_at = ?3 WHERE id = ?1 AND next_at = ?2 AND enabled = 1",params![id,due_at,next])? == 0 { continue; }
                // "Executar agora" no mesmo segundo já ocupa este horário: só avança a agenda.
                let claimed = tx.execute("INSERT INTO bot_runs(id,routine_id,thread_id,name,scheduled_at,status) VALUES(?1,?2,?3,?4,?5,'scheduled') ON CONFLICT(routine_id,scheduled_at) DO NOTHING",params![new_id("run"),id,thread,name,due_at])?;
                tx.commit()?;
                if claimed == 0 {
                    continue;
                }
            }
            // Mais de 90 segundos: app desligado/suspenso. Não acumula pedidos antigos.
            let result = if stamp - due_at > 90 {
                Err(anyhow::anyhow!(
                    "Horário perdido; use Executar agora / missed schedule"
                ))
            } else {
                self.run_bot_routine(daemon, &thread, &id, Some(due_at))
            };
            if let Err(error) = result {
                daemon.db().execute("UPDATE bot_runs SET status = 'missed', error = ?3 WHERE routine_id = ?1 AND scheduled_at = ?2 AND status = 'scheduled'",params![id,due_at,error.to_string()])?;
            }
        }
        Ok(())
    }
}
fn reconcile(db: &rusqlite::Connection) -> Result<()> {
    db.execute("UPDATE bot_runs SET status = COALESCE((SELECT status FROM agent_turns WHERE id = turn_id),'interrupted') WHERE status = 'running' AND turn_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM agent_turns WHERE id = turn_id AND status IN ('running','waiting_approval'))",[])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn daily_schedule_uses_the_next_local_occurrence() {
        let stamp = now();
        for minute in [0, 570, 1439] {
            let next = next_daily(stamp, minute).unwrap();
            assert!(next > stamp);
            assert_eq!(next_daily(next - 1, minute).unwrap(), next);
            let tomorrow = next_daily(next, minute).unwrap();
            assert!(tomorrow > next);
            let stamp = next as libc::time_t;
            let mut local: libc::tm = unsafe { std::mem::zeroed() };
            unsafe {
                libc::localtime_r(&stamp, &mut local);
            }
            assert_eq!(local.tm_hour * 60 + local.tm_min, minute as i32);
        }
    }
}
