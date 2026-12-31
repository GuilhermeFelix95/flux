//! Conversas persistidas dos subagentes: cada um é uma thread real ligada à conversa
//! que o delegou, com as restrições da delegação mantidas depois do reinício.

use super::*;
use flux_protocol::{tr, trf};

/// Restrições da conversa de um subagente.
pub(super) struct Child {
    pub task_id: String,
    pub isolation: String,
    pub worktree_branch: Option<String>,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub working: bool,
}

fn is_effort(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    id.contains("effort") || id.contains("thought") || id.contains("reasoning")
}

/// Modelo/effort da delegação, nos identificadores anunciados pelo agente.
pub(super) fn child_config(child: &Child, options: &[ConfigOption]) -> BTreeMap<String, String> {
    let mut desired = BTreeMap::new();
    if let Some(model) = &child.model {
        let id = options
            .iter()
            .find(|o| o.category == "model" || o.id == "model")
            .map_or("model", |o| o.id.as_str());
        desired.insert(id.to_owned(), model.clone());
    }
    if let Some(effort) = &child.effort {
        let id = options
            .iter()
            .find(|o| is_effort(&o.id))
            .map_or("thought_level", |o| o.id.as_str());
        desired.insert(id.to_owned(), effort.clone());
    }
    desired
}

/// Grava a conversa do filho e o primeiro turno (a tarefa delegada). Devolve o id do turno.
pub(super) fn create_conversation(
    db: &rusqlite::Connection,
    info: &SubagentInfo,
    workspace_id: &str,
    cwd: &Path,
    mode: PermissionMode,
    task: &str,
) -> Result<String> {
    let title: String = format!("{} · {}", info.role, info.title)
        .chars()
        .take(80)
        .collect();
    let (block, turn) = (new_id("block"), new_id("turn"));
    super::bot_delegation::ensure_available(db, &info.parent_thread_id)?;
    let tx = db.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO blocks (id, workspace_id, kind, title, created_at, updated_at)
         VALUES (?1, ?2, 'chat_acp', ?3, ?4, ?4)",
        params![block, workspace_id, title, now()],
    )?;
    tx.execute(
        "INSERT INTO agent_threads
         (id, workspace_id, block_id, provider_id, permission_mode, state, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 'working', ?6, ?6)",
        params![
            info.child_thread_id,
            workspace_id,
            block,
            info.provider,
            mode.as_str(),
            now()
        ],
    )?;
    tx.execute(
        "INSERT INTO agent_turns (id, thread_id, turn_number, user_prompt, status, started_at)
         VALUES (?1, ?2, 1, ?3, 'running', ?4)",
        params![turn, info.child_thread_id, task, now()],
    )?;
    tx.execute(
        "INSERT INTO subagents (task_id, child_thread_id, parent_thread_id, info, cwd)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            info.task_id,
            info.child_thread_id,
            info.parent_thread_id,
            serde_json::to_string(info)?,
            cwd.to_string_lossy()
        ],
    )?;
    tx.commit()?;
    Ok(turn)
}

pub(super) fn save(db: &rusqlite::Connection, info: &SubagentInfo) {
    let saved = serde_json::to_string(info)
        .map_err(anyhow::Error::from)
        .and_then(|json| {
            db.execute(
                "UPDATE subagents SET info = ?2 WHERE task_id = ?1",
                params![info.task_id, json],
            )
            .map_err(Into::into)
        });
    if let Err(error) = saved {
        eprintln!("subagente: {error:#}");
    }
}

fn entry(mut info: SubagentInfo, cwd: PathBuf) -> SubagentEntry {
    // Sem o processo do daemon anterior, o que estava em andamento não termina mais.
    if info.status == SubagentStatus::Working {
        info.status = SubagentStatus::Failed;
        info.error = Some(
            tr!(
                "Interrompido pelo reinício do daemon",
                "Interrupted by a daemon restart"
            )
            .into(),
        );
        info.finished_at = Some(now());
    }
    SubagentEntry {
        done_tx: watch::channel(info.status).0,
        info,
        cwd,
        worktree_base: None,
        cancel: Arc::new(AtomicBool::new(false)),
        cancel_notify: Arc::new(Notify::new()),
    }
}

fn load(db: &rusqlite::Connection) -> Result<HashMap<String, SubagentEntry>> {
    let mut query = db.prepare("SELECT info, cwd FROM subagents")?;
    let rows = query.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut entries = HashMap::new();
    for row in rows {
        let (info, cwd) = row?;
        let info: SubagentInfo = serde_json::from_str(&info)?;
        let entry = entry(info, PathBuf::from(cwd));
        save(db, &entry.info);
        entries.insert(entry.info.task_id.clone(), entry);
    }
    Ok(entries)
}

/// Conversas de subagentes que o usuário ainda não abriu (fora da lista normal).
pub(super) fn unopened(db: &rusqlite::Connection, parent: Option<&str>) -> Result<Vec<String>> {
    let mut query = db.prepare(
        "SELECT child_thread_id FROM subagents
         WHERE opened = 0 AND (?1 IS NULL OR parent_thread_id = ?1)",
    )?;
    let rows = query.query_map([parent], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

impl Hub {
    pub(crate) fn restore(db: &rusqlite::Connection) -> Self {
        let subagents = load(db).unwrap_or_else(|error| {
            eprintln!("subagentes salvos: {error:#}");
            HashMap::new()
        });
        Self {
            subagents: Mutex::new(subagents),
            ..Self::default()
        }
    }

    pub(super) fn child(&self, thread_id: &str) -> Option<Child> {
        self.subagents
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .find(|e| e.info.child_thread_id == thread_id)
            .map(|e| Child {
                task_id: e.info.task_id.clone(),
                isolation: e.info.isolation.clone(),
                worktree_branch: e.info.worktree_branch.clone(),
                cwd: e.cwd.clone(),
                model: e.info.model.clone(),
                effort: e.info.effort.clone(),
                working: e.info.status == SubagentStatus::Working,
            })
    }

    /// Troca de modelo/effort feita na conversa do filho vale só para ela.
    pub(super) fn set_child_config(
        &self,
        daemon: &Daemon,
        thread_id: &str,
        config_id: &str,
        value: &str,
    ) {
        let updated = {
            let mut guard = self.subagents.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = guard
                .values_mut()
                .find(|e| e.info.child_thread_id == thread_id)
            else {
                return;
            };
            if config_id == "model" {
                entry.info.model = Some(value.to_owned());
            } else if is_effort(config_id) {
                entry.info.effort = Some(value.to_owned());
            } else {
                return;
            }
            entry.info.clone()
        };
        save(&daemon.db(), &updated);
    }

    pub(super) fn forget_child(&self, thread_id: &str) {
        self.subagents
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, e| e.info.child_thread_id != thread_id);
    }

    /// Passa a listar a conversa do subagente como uma conversa normal.
    pub(super) fn open_subagent(&self, daemon: &Daemon, task_id: &str) -> Result<Thread> {
        let db = daemon.db();
        let child: String = db
            .query_row(
                "SELECT child_thread_id FROM subagents WHERE task_id = ?1",
                [task_id],
                |row| row.get(0),
            )
            .optional()?
            .with_context(|| {
                trf!(
                    "conversa do subagente não encontrada: {task_id}",
                    "subagent chat not found: {task_id}"
                )
            })?;
        db.execute(
            "UPDATE subagents SET opened = 1 WHERE task_id = ?1",
            [task_id],
        )?;
        Ok(db.query_row(&format!("{THREADS} WHERE t.id = ?1"), [&child], thread_row)?)
    }
}
