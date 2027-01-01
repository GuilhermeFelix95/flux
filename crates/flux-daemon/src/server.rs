//! Servidor JSON-RPC 2.0 sobre Unix Domain Socket.

use flux_protocol::{tr, trf};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
#[cfg(windows)]
use tokio::net::{TcpStream as UnixStream, tcp::OwnedWriteHalf};
#[cfg(unix)]
use tokio::{
    net::{UnixListener, UnixStream, unix::OwnedWriteHalf},
    signal::unix::{SignalKind, signal},
};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use flux_protocol::{CreateTerminal, MAX_FRAME, PROTOCOL_VERSION};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{Notify, broadcast::error::RecvError, mpsc},
    task::{JoinHandle, spawn_blocking},
};

use crate::attention::Attention;
use crate::{
    acp::Hub,
    config::Config,
    memory::{self, MemoryEvents},
    official::{self, Browser},
    orchestrator::{self, OrchestratorEvents},
    plugin::PluginHost,
    terminal::{Settings, Terminal, Update},
    tools::Tools,
    vault::Vault,
    view,
    workspace::{self, Service},
};

const MAX_TERMINALS: usize = 128;
const SHUTDOWN_REPLY_TIMEOUT: Duration = Duration::from_secs(2);
const DRAIN_BEFORE_DONE_TIMEOUT: Duration = Duration::from_millis(500);
const WRITER_STOP_TIMEOUT: Duration = Duration::from_secs(2);
const WRITE_FRAME_TIMEOUT: Duration = Duration::from_secs(2);

struct ZeroizePayload {
    text: String,
    sensitive: bool,
    #[cfg(test)]
    dropped_flag: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl Drop for ZeroizePayload {
    fn drop(&mut self) {
        if self.sensitive {
            crate::credentials::zeroize_string(&mut self.text);
            #[cfg(test)]
            if let Some(flag) = &self.dropped_flag {
                flag.store(true, Ordering::SeqCst);
            }
        }
    }
}

struct ZeroizeOutboundGuard<'a> {
    message: &'a mut Value,
    sensitive: bool,
}

impl Drop for ZeroizeOutboundGuard<'_> {
    fn drop(&mut self) {
        if self.sensitive {
            crate::credentials::zeroize_json_value(self.message);
        }
    }
}

struct DrainOnDrop(mpsc::Receiver<Value>);

impl Drop for DrainOnDrop {
    fn drop(&mut self) {
        self.0.close();
        while let Ok(mut message) = self.0.try_recv() {
            zeroize_if_sensitive(&mut message);
        }
    }
}

/// Conclui quando o sistema pede o encerramento do daemon.
#[cfg(unix)]
fn stop_signal() -> std::io::Result<impl Future<Output = ()>> {
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    })
}

#[cfg(windows)]
fn stop_signal() -> std::io::Result<impl Future<Output = ()>> {
    let mut interrupt = tokio::signal::windows::ctrl_c()?;
    Ok(async move {
        interrupt.recv().await;
    })
}

async fn write_outbound_with_timeout(
    write: &mut OwnedWriteHalf,
    message: &mut Value,
    timeout: Duration,
    #[cfg(test)] dropped_flag: Option<Arc<std::sync::atomic::AtomicBool>>,
) -> bool {
    let sensitive = is_sensitive_outbound(message);
    let _msg_guard = ZeroizeOutboundGuard { message, sensitive };
    let payload = ZeroizePayload {
        text: _msg_guard.message.to_string(),
        sensitive,
        #[cfg(test)]
        dropped_flag,
    };
    let Ok(len) = u32::try_from(payload.text.len()) else {
        return false;
    };
    let len_bytes = len.to_be_bytes();
    tokio::time::timeout(timeout, async {
        write.write_all(&len_bytes).await.is_ok()
            && write.write_all(payload.text.as_bytes()).await.is_ok()
    })
    .await
    .unwrap_or(false)
}

async fn write_outbound(write: &mut OwnedWriteHalf, message: &mut Value) -> bool {
    write_outbound_with_timeout(
        write,
        message,
        WRITE_FRAME_TIMEOUT,
        #[cfg(test)]
        None,
    )
    .await
}

async fn run_writer_loop(
    mut write: OwnedWriteHalf,
    pending: mpsc::Receiver<Value>,
    flush_rx: mpsc::Receiver<(Value, tokio::sync::oneshot::Sender<()>)>,
) {
    let mut pending = DrainOnDrop(pending);
    let mut flush_rx = Some(flush_rx);
    loop {
        tokio::select! {
            biased;
            req = async {
                match flush_rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                match req {
                    Some((mut message, done)) => {
                        // Fecha `pending` ANTES de escrever a resposta de shutdown,
                        // depois drena segredos pendentes e só então sinaliza `done`.
                        pending.0.close();
                        let _ = write_outbound(&mut write, &mut message).await;
                        let _ = tokio::time::timeout(
                            DRAIN_BEFORE_DONE_TIMEOUT,
                            drain_sensitive_channel(&mut pending.0),
                        )
                        .await;
                        let _ = done.send(());
                        return;
                    }
                    None => {
                        // Cliente encerrou escrita (half-close) ou desconectou: fecha `pending`
                        // para recusar novos envios, mas continua esvaziando/escrevendo respostas
                        // já enfileiradas até `None` (sujeito a `WRITE_FRAME_TIMEOUT` e `WRITER_STOP_TIMEOUT`).
                        pending.0.close();
                        flush_rx = None;
                    }
                }
            }
            maybe = pending.0.recv() => {
                let Some(mut message) = maybe else {
                    break;
                };
                if !write_outbound(&mut write, &mut message).await {
                    break;
                }
            }
        }
    }
    drain_sensitive_channel(&mut pending.0).await;
}

async fn flush_shutdown_reply(
    flush_tx: &mpsc::Sender<(Value, tokio::sync::oneshot::Sender<()>)>,
    response: Value,
) -> bool {
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    match flush_tx.send((response, done_tx)).await {
        Ok(()) => tokio::time::timeout(SHUTDOWN_REPLY_TIMEOUT, done_rx)
            .await
            .is_ok_and(|res| res.is_ok()),
        Err(mpsc::error::SendError((mut dropped, _))) => {
            zeroize_if_sensitive(&mut dropped);
            false
        }
    }
}

fn jsonrpc_ok(id: Value, result: Value) -> Value {
    let mut map = serde_json::Map::with_capacity(3);
    map.insert("jsonrpc".into(), Value::String("2.0".into()));
    map.insert("id".into(), id);
    map.insert("result".into(), result);
    Value::Object(map)
}

fn jsonrpc_err(id: Value, message: String) -> Value {
    let mut err = serde_json::Map::with_capacity(2);
    err.insert("code".into(), Value::Number((-32000).into()));
    err.insert("message".into(), Value::String(message));
    let mut map = serde_json::Map::with_capacity(3);
    map.insert("jsonrpc".into(), Value::String("2.0".into()));
    map.insert("id".into(), id);
    map.insert("error".into(), Value::Object(err));
    Value::Object(map)
}

fn is_sensitive_outbound(msg: &Value) -> bool {
    if msg["method"].as_str() == Some("browser.frame") {
        return false;
    }
    if let Some(arr) = msg["result"].as_array() {
        return arr.iter().any(|item| item.get("auth_token").is_some());
    }
    msg["result"].get("auth_token").is_some() || msg["params"].get("auth_token").is_some()
}

fn zeroize_if_sensitive(msg: &mut Value) {
    if is_sensitive_outbound(msg) {
        crate::credentials::zeroize_json_value(msg);
    }
}

async fn send_response(out: &mpsc::Sender<Value>, response: Value) -> bool {
    match out.send(response).await {
        Ok(()) => true,
        Err(mpsc::error::SendError(mut dropped)) => {
            zeroize_if_sensitive(&mut dropped);
            false
        }
    }
}

async fn drain_sensitive_channel(pending: &mut mpsc::Receiver<Value>) {
    pending.close();
    while let Some(mut message) = pending.recv().await {
        zeroize_if_sensitive(&mut message);
    }
}

pub struct Paths {
    pub config: PathBuf,
    pub scrollback: PathBuf,
    pub runtime: PathBuf,
    pub worktrees: PathBuf,
}

pub struct Daemon {
    pub(crate) paths: Paths,
    pub(crate) config: RwLock<Config>,
    /// Um por vez: serializa também as operações do Git.
    db: Mutex<Connection>,
    /// Serializa escritas de arquivo do editor sem segurar o mutex global do SQLite durante `fsync`.
    file_write_lock: Mutex<()>,
    pub(crate) agent_dirs: crate::agent_dir::AgentDirs,
    terminals: Mutex<BTreeMap<String, Arc<Terminal>>>,
    next_id: AtomicU64,
    shutdown: Notify,
    shutting_down: std::sync::atomic::AtomicBool,
    ui_channel_active: std::sync::atomic::AtomicBool,
    #[cfg(windows)]
    ipc_secret: std::sync::OnceLock<[u8; flux_protocol::ipc::SECRET_LEN]>,
    pub(crate) agents: Hub,
    pub(crate) computer: Arc<crate::computer::Computer>,
    pub(crate) plugins: PluginHost,
    browser: Browser,
    tools: Tools,
    pub(crate) orchestrators: OrchestratorEvents,
    pub(crate) memories: MemoryEvents,
    pub(crate) vault: Arc<Vault>,
    attention: Mutex<Attention>,
}

#[derive(Deserialize)]
struct Request {
    id: Value,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Deserialize)]
struct Target {
    id: String,
}

#[derive(Deserialize)]
struct Input {
    id: String,
    data: String,
}

#[derive(Deserialize)]
struct Select {
    id: String,
    col: u16,
    row: i32,
    #[serde(default)]
    right: bool,
    clicks: Option<u8>,
}

#[derive(Deserialize)]
struct ScrollBy {
    id: String,
    lines: i32,
}

#[derive(Deserialize)]
struct Resize {
    id: String,
    cols: u16,
    rows: u16,
}

fn take_mcp_params(params: &mut crate::credentials::ZeroizeJson) -> Value {
    if let Some(object) = params.0.as_object_mut()
        && let Some(mut key) = object.remove("mcp_delegation_key")
    {
        crate::credentials::zeroize_json_value(&mut key);
    }
    std::mem::take(&mut params.0)
}

/// Papel declarado/tainted da conexão IPC (defesa contra mistura entre MCP/agente e UI).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClientRole {
    Unknown,
    Ui,
    Mcp,
}

/// Estado de uma conexão: fila de saída e assinaturas ativas.
struct Client {
    out: mpsc::Sender<Value>,
    attached: HashMap<String, JoinHandle<()>>,
    /// Clique e teclado para a tela do navegador, enquanto acompanhada.
    browser_input: Option<mpsc::Sender<String>>,
    role: ClientRole,
    /// Processo do outro lado do socket, quando o sistema informa.
    peer: Option<i32>,
}

impl Drop for Client {
    fn drop(&mut self) {
        self.attached.values().for_each(JoinHandle::abort);
    }
}

impl Daemon {
    pub fn new(paths: Paths, config: Config, db: Connection) -> Arc<Self> {
        Self::new_with_vault(paths, config, db, Arc::new(Vault::default()))
    }

    pub fn new_with_vault(
        paths: Paths,
        config: Config,
        db: Connection,
        vault: Arc<Vault>,
    ) -> Arc<Self> {
        let plugins = PluginHost::default();
        let official = paths
            .worktrees
            .parent()
            .unwrap_or(&paths.worktrees)
            .join("official/browser");
        let events = plugins.clone_emitter();
        let browser = Browser::new(
            official,
            &paths.runtime,
            Arc::new(move || events("official")),
        );
        let events = plugins.clone_emitter();
        let tools = Tools::new(
            paths
                .worktrees
                .parent()
                .unwrap_or(&paths.worktrees)
                .join("agents"),
            Arc::new(move || events("tools")),
        );
        crate::acp::split_provider_config(&db);
        let agents = Hub::restore(&db);
        Arc::new(Self {
            browser,
            tools,
            paths,
            config: RwLock::new(config),
            db: Mutex::new(db),
            file_write_lock: Mutex::new(()),
            agent_dirs: Default::default(),
            terminals: Mutex::default(),
            next_id: AtomicU64::new(1),
            shutdown: Notify::new(),
            attention: Mutex::default(),
            shutting_down: std::sync::atomic::AtomicBool::new(false),
            ui_channel_active: std::sync::atomic::AtomicBool::new(false),
            #[cfg(windows)]
            ipc_secret: Default::default(),
            agents,
            computer: Default::default(),
            plugins,
            orchestrators: OrchestratorEvents::default(),
            memories: MemoryEvents::default(),
            vault,
        })
    }

    pub(crate) fn is_ui_channel_active(&self) -> bool {
        self.ui_channel_active
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn browser_status(&self) -> flux_protocol::OfficialPlugin {
        self.browser.status()
    }

    fn terminals(&self) -> MutexGuard<'_, BTreeMap<String, Arc<Terminal>>> {
        self.terminals.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn terminal(&self, id: &str) -> Result<Arc<Terminal>> {
        self.terminals()
            .get(id)
            .cloned()
            .with_context(|| trf!("terminal não encontrado: {id}", "terminal not found: {id}"))
    }

    pub(crate) fn attention(&self) -> std::sync::MutexGuard<'_, Attention> {
        self.attention.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Pendências derivadas dos terminais vivos do daemon (sem texto de OSC).
    pub(crate) fn terminal_attention(
        &self,
        focused: &[String],
    ) -> Vec<flux_protocol::AttentionItem> {
        self.terminals()
            .values()
            .filter_map(|terminal| {
                let focused = focused.iter().any(|id| id == &terminal.id);
                terminal.attention_item(focused)
            })
            .collect()
    }

    pub(crate) fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Ordem estrita de locks (DAG sem ciclos): `file_write_lock` -> `db`.
    /// `workspace.file_read` e `workspace.file_write` liberam `db` antes de I/O/`fsync`.
    fn github_call(&self, method: &str, params: Value) -> Result<Value> {
        let dir = match params["workspace_id"].as_str() {
            Some(id) => {
                let path = workspace::find(&self.db(), id)?.path;
                Some(panel_dir(Path::new(&path), params["dir"].as_str())?)
            }
            None => None,
        };
        crate::github::call(&Default::default(), method, &params, dir.as_deref())
    }

    pub(crate) fn workspace_call(&self, method: &str, params: Value) -> Result<Value> {
        if method == "workspace.file_read" {
            let ws_id = params["workspace_id"]
                .as_str()
                .context(tr!("faltou workspace_id", "missing workspace_id"))?;
            let rel = params["path"]
                .as_str()
                .context(tr!("faltou path", "missing path"))?;
            let ws_path = {
                let db = self.db();
                workspace::find(&db, ws_id)?.path
            };
            return Ok(serde_json::to_value(crate::files::read_file_safe(
                Path::new(&ws_path),
                rel,
            )?)?);
        }
        if method == "workspace.file_write" {
            let req: flux_protocol::FileWriteRequest = serde_json::from_value(params)?;
            let _write_guard = self
                .file_write_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let ws_path = {
                let db = self.db();
                workspace::find(&db, &req.workspace_id)?.path
            };
            return Ok(serde_json::to_value(crate::files::write_file_safe(
                Path::new(&ws_path),
                &req.path,
                &req.content,
                req.expected_version.as_deref(),
                req.create_new,
            )?)?);
        }
        // A busca no remoto leva tempo; a lista vem depois, pelo caminho normal.
        if method == "workspace.branches" && params["fetch"] == true {
            let id = params["project_id"]
                .as_str()
                .context(tr!("faltou project_id", "missing project_id"))?;
            let root = workspace::project_root(&self.db(), id)?;
            crate::git::fetch(&root);
        }
        // Rede e hooks levam tempo: nada de segurar o banco.
        if matches!(
            method,
            "workspace.git_flow" | "workspace.git_action" | "workspace.git_ci_prompt"
        ) {
            let ws_id = params["workspace_id"]
                .as_str()
                .context(tr!("faltou workspace_id", "missing workspace_id"))?;
            let ws_path = {
                let db = self.db();
                workspace::find(&db, ws_id)?.path
            };
            let ws_path = panel_dir(Path::new(&ws_path), params["dir"].as_str())?;
            let ws_path = ws_path.as_path();
            if method == "workspace.git_action" {
                let action = serde_json::from_value(params["action"].clone())?;
                crate::forge::act(ws_path, &action)?;
                return Ok(json!({}));
            }
            if method == "workspace.git_ci_prompt" {
                let number = params["number"]
                    .as_u64()
                    .context(tr!("faltou o número do PR", "missing the PR number"))?;
                let branch = params["branch"]
                    .as_str()
                    .context(tr!("faltou a branch", "missing the branch"))?;
                let head = params["head"]
                    .as_str()
                    .context(tr!("faltou o commit do PR", "missing the PR commit"))?;
                let prompt = crate::forge::ci_prompt(ws_path, number, branch, head)?;
                return Ok(json!({"prompt": prompt}));
            }
            return Ok(serde_json::to_value(crate::forge::flow(ws_path)?)?);
        }
        // O agente pode estar em outra worktree: o status diz qual, sem segurar o banco.
        if method == "workspace.status"
            && let Some(thread) = params["agent_thread"].as_str().map(str::to_owned)
        {
            let ws_id = params["workspace_id"]
                .as_str()
                .context(tr!("faltou workspace_id", "missing workspace_id"))?;
            let ws_path = {
                let db = self.db();
                workspace::find(&db, ws_id)?.path
            };
            let ws_path = Path::new(&ws_path);
            // O painel mostra a pasta em que a conversa trabalha, a mesma do selo.
            let place = self.agent_dirs.place(&thread, ws_path);
            let dir = place.as_ref().map_or(ws_path, |p| Path::new(&p.path));
            let mut status = if params["scope"] == "branch" {
                crate::git::branch_status(dir)?
            } else {
                crate::git::status(dir)?
            };
            status.agent = place;
            return Ok(serde_json::to_value(status)?);
        }
        if method == "workspace.diff"
            && params["turn"].is_null()
            && (params["dir"].is_string() || params["scope"] == "branch")
        {
            let ws_id = params["workspace_id"]
                .as_str()
                .context(tr!("faltou workspace_id", "missing workspace_id"))?;
            let ws_path = {
                let db = self.db();
                workspace::find(&db, ws_id)?.path
            };
            let dir = panel_dir(Path::new(&ws_path), params["dir"].as_str())?;
            let path = params["path"].as_str();
            let diff = if params["scope"] == "branch" {
                crate::git::diff_branch(&dir, &self.paths.runtime, path)?
            } else {
                crate::git::diff_working(&dir, &self.paths.runtime, path)?
            };
            return Ok(serde_json::to_value(diff)?);
        }
        // Coordena `rollback` e `remove` com `file_write` mantendo a ordem `file_write_lock` -> `db`.
        let _write_guard = matches!(method, "workspace.rollback" | "workspace.remove").then(|| {
            self.file_write_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner())
        });
        let db = self.db();
        let config = self.config.read().unwrap_or_else(|e| e.into_inner());
        Service {
            db: &db,
            settings: &config.workspaces,
            worktrees: self.paths.worktrees.clone(),
            tmp: self.paths.runtime.clone(),
        }
        .call(method, params)
    }

    /// Depois de excluir uma conversa: a worktree sem uso vai junto.
    /// Workspace para uma conversa: o da `branch` numa worktree, ou o principal.
    pub(crate) fn workspace_for_branch(
        &self,
        project_id: &str,
        branch: Option<&str>,
    ) -> Result<(flux_protocol::Workspace, bool)> {
        let found = {
            let db = self.db();
            let config = self.config.read().unwrap_or_else(|e| e.into_inner());
            let service = Service {
                db: &db,
                settings: &config.workspaces,
                worktrees: self.paths.worktrees.clone(),
                tmp: self.paths.runtime.clone(),
            };
            match branch {
                Some(branch) => service.for_branch(project_id, branch)?,
                None => (service.main(project_id)?, false),
            }
        };
        self.plugins.dispatch_event(
            "workspace.updated",
            json!({"action": "workspace.create", "result": {}}),
        );
        Ok(found)
    }

    pub(crate) fn discard_unused_worktree(&self, workspace_id: &str) {
        let Ok(workspace) = workspace::find(&self.db(), workspace_id) else {
            return;
        };
        if self
            .terminals()
            .values()
            .map(|t| t.info())
            .any(|t| t.exit_code.is_none() && t.workspace_id.as_deref() == Some(workspace_id))
            || self
                .agents
                .folder_in_use(workspace_id, Path::new(&workspace.path))
        {
            return;
        }
        let removed = {
            let db = self.db();
            let config = self.config.read().unwrap_or_else(|e| e.into_inner());
            Service {
                db: &db,
                settings: &config.workspaces,
                worktrees: self.paths.worktrees.clone(),
                tmp: self.paths.runtime.clone(),
            }
            .discard_if_unused(workspace_id)
        };
        match removed {
            Ok(true) => self.plugins.dispatch_event(
                "workspace.updated",
                json!({"action": "workspace.remove", "result": {}}),
            ),
            Ok(false) => {}
            Err(error) => eprintln!("flux-daemon: worktree mantida: {error:#}"),
        }
    }

    fn ensure_terminals_can_close(&self, workspace_id: &str, force: bool) -> Result<()> {
        ensure!(
            force
                || self
                    .terminals()
                    .values()
                    .all(|t| t.workspace_id.as_deref() != Some(workspace_id)
                        || t.info().exit_code.is_some()),
            tr!(
                "o workspace tem terminais em execução; confirme com force",
                "the workspace has running terminals; confirm with force"
            )
        );
        Ok(())
    }

    /// Encerra os terminais do workspace; sem `force`, apenas recusa.
    async fn close_terminals(&self, workspace_id: &str, force: bool) -> Result<()> {
        let open: Vec<_> = self
            .terminals()
            .values()
            .filter(|t| t.workspace_id.as_deref() == Some(workspace_id))
            .cloned()
            .collect();
        ensure!(
            force || open.iter().all(|t| t.info().exit_code.is_some()),
            tr!(
                "o workspace tem terminais em execução; confirme com force",
                "the workspace has running terminals; confirm with force"
            )
        );
        for terminal in open {
            self.terminals().remove(&terminal.id);
            spawn_blocking(move || terminal.discard()).await?;
        }
        Ok(())
    }

    async fn remove_owner(
        self: Arc<Self>,
        params: Value,
        owner: &str,
        is_workspace: bool,
        force: bool,
        delete_credentials: bool,
        reservation: crate::acp::OwnerRemoval,
    ) -> Result<Value> {
        let mut project_removal = None;
        if is_workspace {
            ensure!(
                workspace::find(&self.db(), owner)?.is_worktree,
                tr!(
                    "o workspace principal sai junto com o projeto",
                    "the main workspace is removed along with the project"
                )
            );
            self.ensure_terminals_can_close(owner, force)?;
        } else if !delete_credentials {
            project_removal = Some(self.vault.begin_project_removal(&self, owner)?);
        }
        self.agents.close(&self, owner, force)?;
        if is_workspace {
            self.vault.cancel_workspace(&self, owner);
            self.close_terminals(owner, force).await?;
        } else {
            if delete_credentials {
                self.vault.delete_project_entries(&self, owner).await?;
                project_removal = Some(self.vault.begin_project_removal(&self, owner)?);
            }
            if force {
                let ids: Vec<String> = {
                    let db = self.db();
                    let mut query =
                        db.prepare("SELECT id FROM workspaces WHERE project_id = ?1")?;
                    query
                        .query_map([owner], |row| row.get(0))?
                        .collect::<rusqlite::Result<_>>()?
                };
                for id in &ids {
                    self.close_terminals(id, true).await?;
                }
            }
        }
        spawn_blocking(move || {
            let (_reservation, _project_removal) = (reservation, project_removal);
            let method = if is_workspace {
                "workspace.remove"
            } else {
                "project.remove"
            };
            self.workspace_call(method, params)
        })
        .await?
    }

    pub(crate) fn socket(&self) -> PathBuf {
        self.paths.runtime.join("daemon.sock")
    }

    /// Atende até `daemon.shutdown`, SIGTERM ou SIGINT.
    pub async fn serve(self: Arc<Self>) -> Result<()> {
        self.serve_with_ui(None).await
    }

    /// Inicia o servidor IPC e, quando fornecido, adota o canal privado herdado (`--ui-fd`)
    /// como única conexão com papel `ClientRole::Ui`.
    pub async fn serve_with_ui(
        self: Arc<Self>,
        ui_stream: Option<flux_protocol::ipc::Stream>,
    ) -> Result<()> {
        fs::create_dir_all(&self.paths.runtime)?;
        crate::compat::set_mode(&self.paths.runtime, 0o700)?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.paths.runtime.join("flux-daemon.lock"))?;
        lock.try_lock().context(tr!(
            "já há um flux-daemon em execução",
            "a flux-daemon is already running"
        ))?;

        // Com o lock em mãos, um socket existente é órfão.
        let socket = self.socket();
        let _ = fs::remove_file(&socket);
        #[cfg(unix)]
        let listener =
            UnixListener::bind(&socket).with_context(|| format!("abrir {}", socket.display()))?;
        #[cfg(unix)]
        crate::compat::set_mode(&socket, 0o600)?;
        #[cfg(windows)]
        let listener = {
            let (listener, secret) = flux_protocol::ipc::bind(&socket)
                .with_context(|| format!("abrir {}", socket.display()))?;
            listener.set_nonblocking(true)?;
            let _ = self.ipc_secret.set(secret);
            tokio::net::TcpListener::from_std(listener)?
        };
        crate::credentials::cleanup_stale_root(&self.paths.runtime);

        self.plugins.discover(&self);
        self.plugins.start_status_plugins(&self);

        if let Some(std_ui) = ui_stream {
            std_ui.set_nonblocking(true)?;
            let ui_tokio = UnixStream::from_std(std_ui)?;
            let daemon = Arc::clone(&self);
            daemon
                .ui_channel_active
                .store(true, std::sync::atomic::Ordering::SeqCst);
            tokio::spawn(async move {
                daemon
                    .clone()
                    .connection_with_role(ui_tokio, ClientRole::Ui)
                    .await;
                daemon
                    .ui_channel_active
                    .store(false, std::sync::atomic::Ordering::SeqCst);
                // Ao desconectar o canal privado da UI, cancela aprovações e execuções do cofre.
                daemon.vault.cancel_all();
            });
        }

        let watcher = Arc::clone(&self);
        let attention_watch = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                tick.tick().await;
                let daemon = Arc::clone(&watcher);
                if let Err(error) = spawn_blocking(move || crate::attention::tick(&daemon)).await {
                    eprintln!("{}", trf!("atenção: {error}", "attention: {error}"));
                }
            }
        });

        let routines_daemon = Arc::clone(&self);
        let routines_watch = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(15));
            loop {
                tick.tick().await;
                let daemon = Arc::clone(&routines_daemon);
                match spawn_blocking(move || daemon.agents.tick_bot_routines(&daemon)).await {
                    Ok(Ok(())) => {}
                    error => eprintln!("bot routines: {error:?}"),
                }
            }
        });
        let stop = stop_signal()?;
        tokio::pin!(stop);
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        loop {
            tokio::select! {
                biased;
                _ = self.shutdown.notified() => break,
                _ = &mut stop => break,
                accepted = listener.accept() => {
                    let stream = accepted?.0;
                    if self.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
                        drop(stream);
                        continue;
                    }
                    tokio::spawn(Arc::clone(&self).connection_with_role(stream, ClientRole::Unknown));
                }
                _ = tick.tick() => self.terminals().values().for_each(|t| t.tick()),
            }
        }
        self.shutting_down
            .store(true, std::sync::atomic::Ordering::SeqCst);

        drop(listener);
        attention_watch.abort();
        routines_watch.abort();
        let drained = self
            .vault
            .cancel_all_and_wait(crate::vault::VAULT_SHUTDOWN_DRAIN_TIMEOUT)
            .await;
        if !drained {
            let remaining = self.vault.inflight_count();
            self.vault.audit_shutdown_timeout(&self, remaining);
            let timeout = crate::vault::VAULT_SHUTDOWN_DRAIN_TIMEOUT;
            eprintln!(
                "{}",
                trf!(
                    "Cofre: tempo limite ({timeout:?}) ao drenar {remaining} operação(ões) em voo; consulte vault_audit.",
                    "Vault: timed out ({timeout:?}) draining {remaining} in-flight operation(s); check vault_audit."
                )
            );
        }
        self.plugins.shutdown_all();
        self.browser.cancel();
        if let Err(error) = self.browser.close_sessions() {
            eprintln!("Navegador: {error}");
        }
        let terminals: Vec<_> = self.terminals().values().cloned().collect();
        let handles: Vec<_> = terminals
            .into_iter()
            .map(|t| spawn_blocking(move || t.terminate()))
            .collect();
        for handle in handles {
            handle.await?;
        }
        crate::credentials::cleanup_stale_root(&self.paths.runtime);
        self.db().execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
        // Remove o socket só no fim, imediatamente antes de liberar `flux-daemon.lock`.
        let _ = fs::remove_file(&socket);
        Ok(())
    }

    /// Eventos que só a interface recebe.
    fn subscribe_ui(&self, client: &mut Client) {
        let mut mem_rx = self.memories.subscribe();
        let mem_out = client.out.clone();
        client.attached.insert(
            "__memories__".into(),
            tokio::spawn(async move {
                loop {
                    match mem_rx.recv().await {
                        Ok(msg) => {
                            if mem_out.send(msg).await.is_err() {
                                break;
                            }
                        }
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => break,
                    }
                }
            }),
        );
        let mut vault_rx = self.vault.subscribe();
        let vault_out = client.out.clone();
        client.attached.insert(
            "__vault__".into(),
            tokio::spawn(async move {
                loop {
                    match vault_rx.recv().await {
                        Ok(msg) => {
                            if vault_out.send(msg).await.is_err() {
                                break;
                            }
                        }
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => break,
                    }
                }
            }),
        );
    }

    /// Devolve o canal privado à interface que reabriu com o daemon ocupado.
    /// Só com o canal livre, e só para o processo do `flux-app` instalado.
    /// Decisões que são do usuário só valem vindas do app. Recusa quem não é o app quando ele
    /// está conectado, ou quando o pedido parte de um processo do próprio daemon (um agente).
    /// Conversa em "permitir tudo" já recebeu essa autorização e não muda.
    fn reserved_for_app(&self, client: &Client, method: &str, params: &Value) -> bool {
        if client.role == ClientRole::Ui
            || !matches!(
                method,
                "acp.resolve_permission"
                    | "acp.set_mode"
                    | "acp.answer_question"
                    | "acp.thread_delete"
                    | "acp.thread_set_branch"
                    | "orchestrator.delete"
                    | "plugin.delete"
                    | "plugin.enable"
                    | "plugin.disable"
            )
        {
            return false;
        }
        let thread = params["thread_id"].as_str().map(str::to_owned).or_else(|| {
            let request = params["request_id"].as_str()?;
            self.agents.question_thread(request)
        });
        let autonomous = thread.is_some_and(|thread| {
            self.db()
                .query_row(
                    "SELECT permission_mode FROM agent_threads WHERE id = ?1",
                    [thread],
                    |row| row.get::<_, String>(0),
                )
                .is_ok_and(|mode| mode == "autonomous")
        });
        if autonomous {
            return false;
        }
        let daemon = std::process::id() as i32;
        self.ui_channel_active
            .load(std::sync::atomic::Ordering::SeqCst)
            || client
                .peer
                .is_none_or(|pid| crate::ui_peer::descends_from(pid, daemon))
    }

    fn claim_ui(&self, client: &mut Client, peer: Option<i32>) -> &'static str {
        use std::sync::atomic::Ordering::SeqCst;
        if client.role != ClientRole::Unknown || !peer.is_some_and(crate::ui_peer::is_installed_app)
        {
            return "denied";
        }
        if self
            .ui_channel_active
            .compare_exchange(false, true, SeqCst, SeqCst)
            .is_err()
        {
            return "occupied";
        }
        client.role = ClientRole::Ui;
        self.subscribe_ui(client);
        "granted"
    }

    async fn connection_with_role(self: Arc<Self>, stream: UnixStream, initial_role: ClientRole) {
        if self.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        #[cfg(unix)]
        let peer = stream.peer_cred().ok().and_then(|cred| cred.pid());
        #[cfg(windows)]
        let (stream, peer) = {
            let mut stream = stream;
            let mut sent = [0; flux_protocol::ipc::SECRET_LEN];
            let read = tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut sent));
            let Some(secret) = self.ipc_secret.get() else {
                return;
            };
            if !matches!(read.await, Ok(Ok(_))) || sent != *secret {
                return;
            }
            let _ = stream.set_nodelay(true);
            let peer = crate::ui_peer::peer_pid(&stream);
            (stream, peer)
        };
        let (mut read, write) = stream.into_split();
        let (out, pending) = mpsc::channel::<Value>(256);
        let (flush_tx, flush_rx) = mpsc::channel::<(Value, tokio::sync::oneshot::Sender<()>)>(1);
        let mut writer = tokio::spawn(run_writer_loop(write, pending, flush_rx));

        let mut client = Client {
            out,
            attached: HashMap::new(),
            browser_input: None,
            role: initial_role,
            peer,
        };
        let mut plugin_rx = self.plugins.subscribe();
        let plugin_out = client.out.clone();
        client.attached.insert(
            "__plugins__".into(),
            tokio::spawn(async move {
                loop {
                    match plugin_rx.recv().await {
                        Ok(msg) => {
                            if plugin_out.send(msg).await.is_err() {
                                break;
                            }
                        }
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => break,
                    }
                }
            }),
        );
        let mut orch_rx = self.orchestrators.subscribe();
        let orch_out = client.out.clone();
        client.attached.insert(
            "__orchestrators__".into(),
            tokio::spawn(async move {
                loop {
                    match orch_rx.recv().await {
                        Ok(msg) => {
                            if orch_out.send(msg).await.is_err() {
                                break;
                            }
                        }
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => break,
                    }
                }
            }),
        );
        if initial_role == ClientRole::Ui {
            self.subscribe_ui(&mut client);
        }
        let mut claimed_ui = false;
        let mut shutdown = false;
        let mut shutdown_flushed = false;
        while let Ok(len) = read.read_u32().await {
            if len as usize > MAX_FRAME {
                break;
            }
            let mut payload = vec![0; len as usize];
            if read.read_exact(&mut payload).await.is_err() {
                crate::credentials::zeroize_bytes(&mut payload);
                break;
            }
            let parsed = serde_json::from_slice::<Request>(&payload);
            crate::credentials::zeroize_bytes(&mut payload);
            let (id, outcome) = match parsed {
                Ok(request) => {
                    shutdown = request.method == "daemon.shutdown";
                    if request.method == "daemon.claim_ui" {
                        let status = self.claim_ui(&mut client, peer);
                        claimed_ui |= status == "granted";
                        let response = jsonrpc_ok(request.id, json!({"status": status}));
                        if !send_response(&client.out, response).await {
                            break;
                        }
                        continue;
                    }
                    if client.role == ClientRole::Ui
                        && matches!(
                            request.method.as_str(),
                            "plugin.github_install"
                                | "plugin.github_check"
                                | "plugin.github_update"
                                | "plugin.apply_update"
                                | "plugin.rollback"
                        )
                    {
                        let daemon = Arc::clone(&self);
                        let out = client.out.clone();
                        tokio::spawn(async move {
                            let id = request.id;
                            let outcome = spawn_blocking(move || {
                                daemon
                                    .plugins
                                    .call(&daemon, &request.method, request.params)
                            })
                            .await;
                            let response = match outcome {
                                Ok(Ok(result)) => jsonrpc_ok(id, result),
                                Ok(Err(error)) => jsonrpc_err(id, format!("{error:#}")),
                                Err(error) => jsonrpc_err(id, error.to_string()),
                            };
                            let _ = send_response(&out, response).await;
                        });
                        continue;
                    }
                    // Só a interface fala com o GitHub por aqui; a rede fica fora da fila.
                    if request.method.starts_with("github.") {
                        if client.role != ClientRole::Ui {
                            let response = jsonrpc_err(
                                request.id,
                                tr!(
                                    "só a interface do Flux pode usar o GitHub por aqui",
                                    "only the Flux interface can use GitHub through here"
                                )
                                .into(),
                            );
                            let _ = send_response(&client.out, response).await;
                            continue;
                        }
                        if request.method == "github.alert" {
                            self.attention().github_alert();
                            let response = jsonrpc_ok(request.id, json!({}));
                            let _ = send_response(&client.out, response).await;
                            continue;
                        }
                        let daemon = Arc::clone(&self);
                        let out = client.out.clone();
                        tokio::spawn(async move {
                            let id = request.id;
                            let outcome = spawn_blocking(move || {
                                daemon.github_call(&request.method, request.params)
                            })
                            .await;
                            let response = match outcome {
                                Ok(Ok(result)) => jsonrpc_ok(id, result),
                                Ok(Err(error)) => jsonrpc_err(id, format!("{error:#}")),
                                Err(error) => jsonrpc_err(id, error.to_string()),
                            };
                            let _ = send_response(&out, response).await;
                        });
                        continue;
                    }
                    // A interface consulta o Git a cada 2 s: não pode segurar a digitação.
                    if client.role == ClientRole::Ui
                        && matches!(
                            request.method.as_str(),
                            "workspace.status"
                                | "workspace.diff"
                                | "workspace.git_flow"
                                | "workspace.git_action"
                                | "workspace.git_ci_prompt"
                                | "workspace.branches"
                        )
                    {
                        let daemon = Arc::clone(&self);
                        let out = client.out.clone();
                        tokio::spawn(async move {
                            let id = request.id;
                            let outcome = spawn_blocking(move || {
                                daemon.workspace_call(&request.method, request.params)
                            })
                            .await;
                            let response = match outcome {
                                Ok(Ok(result)) => jsonrpc_ok(id, result),
                                Ok(Err(error)) => jsonrpc_err(id, format!("{error:#}")),
                                Err(error) => jsonrpc_err(id, error.to_string()),
                            };
                            let _ = send_response(&out, response).await;
                        });
                        continue;
                    }
                    // O consumo consulta CLIs e leva segundos: responde à parte para não
                    // segurar o resto da fila (projetos e conversas na abertura).
                    if request.method == "acp.usage" {
                        let daemon = Arc::clone(&self);
                        let out = client.out.clone();
                        tokio::spawn(async move {
                            let id = request.id;
                            let force = request.params["force"].as_bool().unwrap_or(false);
                            let outcome =
                                spawn_blocking(move || daemon.agents.usage_summary(&daemon, force))
                                    .await;
                            let response = match outcome {
                                Ok(Ok(summary)) => jsonrpc_ok(id, json!(summary)),
                                Ok(Err(error)) => jsonrpc_err(id, format!("{error:#}")),
                                Err(error) => jsonrpc_err(id, error.to_string()),
                            };
                            let _ = send_response(&out, response).await;
                        });
                        continue;
                    }
                    // Espera um modelo responder: fora da fila da conexão.
                    if client.role == ClientRole::Ui && request.method == "acp.commit_message" {
                        let daemon = Arc::clone(&self);
                        let out = client.out.clone();
                        tokio::spawn(async move {
                            let id = request.id;
                            let thread = request.params["thread_id"].as_str().unwrap_or_default();
                            let response = match daemon.agents.commit_message(&daemon, thread).await
                            {
                                Ok(message) => jsonrpc_ok(id, json!({"message": message})),
                                Err(error) => jsonrpc_err(id, format!("{error:#}")),
                            };
                            let _ = send_response(&out, response).await;
                        });
                        continue;
                    }
                    // Nunca bloqueia o loop IPC da UI durante chamadas D-Bus do cofre.
                    if client.role == ClientRole::Ui && request.method.starts_with("vault.") {
                        let daemon = Arc::clone(&self);
                        let out = client.out.clone();
                        tokio::spawn(async move {
                            let id = request.id;
                            let outcome = daemon
                                .vault
                                .call(&daemon, &request.method, request.params)
                                .await;
                            let response = match outcome {
                                Ok(result) => jsonrpc_ok(id, result),
                                Err(error) => jsonrpc_err(id, format!("{error:#}")),
                            };
                            let _ = send_response(&out, response).await;
                        });
                        continue;
                    }
                    let outcome = self
                        .call(&request.method, request.params, &mut client)
                        .await;
                    (request.id, outcome)
                }
                Err(error) => (Value::Null, Err(error.into())),
            };
            let response = match outcome {
                Ok((result, follow)) => {
                    let response = jsonrpc_ok(id, result);
                    if shutdown {
                        shutdown_flushed = flush_shutdown_reply(&flush_tx, response).await;
                        break;
                    }
                    if !send_response(&client.out, response).await {
                        break;
                    }
                    // Eventos só começam depois da resposta do attach.
                    if let Some((id, task)) = follow {
                        let handle = tokio::spawn(task);
                        if let Some(old) = client.attached.insert(id, handle) {
                            old.abort();
                        }
                    }
                    continue;
                }
                Err(error) => jsonrpc_err(id, format!("{error:#}")),
            };
            if shutdown {
                shutdown_flushed = flush_shutdown_reply(&flush_tx, response).await;
                break;
            }
            if !send_response(&client.out, response).await {
                break;
            }
        }
        drop(flush_tx);
        drop(client);
        if claimed_ui {
            self.ui_channel_active
                .store(false, std::sync::atomic::Ordering::SeqCst);
            // Como no canal herdado: sem interface, nada fica aprovado no cofre.
            self.vault.cancel_all();
        }
        if shutdown {
            // Se o flush/drenagem estourou o prazo (ex.: socket travado), aborta o writer e
            // aguarda o término para garantir a execução dos guardas RAII antes de `notify_one`.
            if !shutdown_flushed {
                writer.abort();
            }
            let _ = writer.await;
            self.shutdown.notify_one();
        } else if tokio::time::timeout(WRITER_STOP_TIMEOUT, &mut writer)
            .await
            .is_err()
        {
            writer.abort();
            let _ = writer.await;
        }
    }

    async fn call(
        self: &Arc<Self>,
        method: &str,
        params: Value,
        client: &mut Client,
    ) -> Result<(Value, Option<(String, Forward)>)> {
        let target = |params| serde_json::from_value::<Target>(params).map(|t| t.id);
        ensure!(
            !self.reserved_for_app(client, method, &params),
            tr!(
                "essa decisão é sua: faça pelo aplicativo do Flux",
                "this decision is yours: make it in the Flux app"
            )
        );
        let result = match method {
            "attention.list" => {
                // A lista publicada e a inscrição precisam ser atômicas.
                let mut attention = self.attention();
                attention.subscribe(&client.out);
                json!({"items": attention.items()})
            }
            "ui.presence" => {
                // Avisos e erros do daemon seguem o idioma escolhido na interface.
                if let Some(language) = params["language"].as_str() {
                    flux_protocol::i18n::set_language(Some(language));
                }
                let flag = |name: &str| params[name].as_bool().unwrap_or(false);
                let focused_terminal = params["focused_terminal"].as_str().map(str::to_owned);
                let mut attention = self.attention();
                if let (Some(show), Some(sound)) =
                    (params["notify"].as_bool(), params["sound"].as_bool())
                {
                    attention.preferences(show, sound);
                }
                attention.presence(
                    &client.out,
                    flag("focused"),
                    flag("floating"),
                    focused_terminal,
                );
                json!({})
            }
            "daemon.hello" => {
                ensure!(
                    !self.shutting_down.load(std::sync::atomic::Ordering::SeqCst),
                    tr!("daemon em encerramento", "daemon is shutting down")
                );
                let version = params["protocol_version"].as_str().unwrap_or_default();
                ensure!(
                    version == PROTOCOL_VERSION,
                    trf!(
                        "protocolo {version} incompatível com {PROTOCOL_VERSION}; reinicie o daemon",
                        "protocol {version} is incompatible with {PROTOCOL_VERSION}; restart the daemon"
                    )
                );
                // Não aceita auto-declaração `client: "flux-app"` no socket compartilhado
                // para evitar falsificação por qualquer cliente local do mesmo UID.
                json!({"protocol_version": PROTOCOL_VERSION, "version": env!("CARGO_PKG_VERSION")})
            }
            "daemon.status" => json!({
                "pid": std::process::id(),
                "version": env!("CARGO_PKG_VERSION"),
                "terminals": self.terminals().len(),
                "ui_channel": self.is_ui_channel_active(),
                "busy": !self.terminals().is_empty() || self.agents.busy(),
            }),
            // Marca `shutting_down` ANTES de responder para que conexões/hello concorrentes
            // sejam rejeitados imediatamente; `shutdown.notify_one()` ocorre após o envio.
            "daemon.shutdown" => {
                self.shutting_down
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                json!({})
            }
            "daemon.reload_config" => {
                // Erro mantém a configuração anterior.
                let config = Config::load(&self.paths.config)?;
                *self.config.write().unwrap_or_else(|e| e.into_inner()) = config;
                json!({})
            }
            _ if method.starts_with("project.") || method.starts_with("workspace.") => {
                if method == "workspace.file_write" {
                    ensure!(
                        client.role == ClientRole::Ui,
                        tr!(
                            "escrita de arquivo permitida apenas pela interface autenticada",
                            "file writing is only allowed from the authenticated interface"
                        )
                    );
                }
                if method.starts_with("workspace.git_") {
                    ensure!(
                        client.role == ClientRole::Ui,
                        tr!(
                            "ações de Git permitidas apenas pela interface autenticada",
                            "Git actions are only allowed from the authenticated interface"
                        )
                    );
                }
                if method == "workspace.switch_branch" {
                    ensure!(
                        client.role == ClientRole::Ui,
                        tr!(
                            "ações de Git permitidas apenas pela interface autenticada",
                            "Git actions are only allowed from the authenticated interface"
                        )
                    );
                    let id = params["workspace_id"].as_str().unwrap_or_default();
                    let path = workspace::find(&self.db(), id)?.path;
                    // A worktree que vai ceder a branch também não pode estar em uso.
                    let branch = params["branch"].as_str().unwrap_or_default();
                    let holder = workspace::holder(Path::new(&path), branch);
                    if let Some(holder) = holder {
                        let holder_id = self
                            .db()
                            .query_row(
                                "SELECT id FROM workspaces WHERE path = ?1",
                                [holder.to_string_lossy()],
                                |row| row.get::<_, String>(0),
                            )
                            .unwrap_or_default();
                        ensure!(
                            !self.agents.folder_in_use(&holder_id, &holder),
                            tr!(
                                "há um agente trabalhando na pasta que está com essa branch",
                                "an agent is working in the folder that holds this branch"
                            )
                        );
                    }
                    ensure!(
                        !self.agents.folder_in_use(id, Path::new(&path)),
                        tr!(
                            "há um agente trabalhando nesta pasta: espere terminar para trocar de branch",
                            "an agent is working in this folder: wait for it to finish before switching branches"
                        )
                    );
                }
                let res = if matches!(method, "workspace.remove" | "project.remove") {
                    let is_workspace = method == "workspace.remove";
                    let force = params["force"].as_bool().unwrap_or(false);
                    let delete_credentials = !is_workspace && params["delete_credentials"] == true;
                    if delete_credentials {
                        ensure!(
                            client.role == ClientRole::Ui && force,
                            tr!(
                                "apagar credenciais junto com o projeto exige confirmação pela interface",
                                "deleting credentials along with the project requires confirmation in the interface"
                            )
                        );
                    }
                    let owner = params[if is_workspace {
                        "workspace_id"
                    } else {
                        "project_id"
                    }]
                    .as_str()
                    .context("missing removal owner")?
                    .to_owned();
                    let reservation = self.agents.reserve_owner_removal(self, &owner)?;
                    let daemon = Arc::clone(self);
                    // Não solta a reserva se o cliente desconectar durante o cofre ou o Git.
                    tokio::spawn(async move {
                        daemon
                            .remove_owner(
                                params,
                                &owner,
                                is_workspace,
                                force,
                                delete_credentials,
                                reservation,
                            )
                            .await
                    })
                    .await??
                } else {
                    let daemon = Arc::clone(self);
                    let method_name = method.to_owned();
                    spawn_blocking(move || daemon.workspace_call(&method_name, params)).await??
                };
                if matches!(
                    method,
                    "workspace.create" | "workspace.remove" | "project.add" | "project.remove"
                ) {
                    self.plugins.dispatch_event(
                        "workspace.updated",
                        json!({"action": method, "result": &res}),
                    );
                }
                res
            }
            "terminal.create" => {
                let provider_id = params
                    .get("provider_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let mut request: CreateTerminal = serde_json::from_value(params)?;
                if let Some(id) = &request.workspace_id {
                    let path = workspace::find(&self.db(), id)?.path;
                    request.cwd.get_or_insert(path);
                }
                let extra_env = match provider_id.as_deref() {
                    Some(pid) => self.agents.interactive_env_for_provider(self, pid)?,
                    None => Vec::new(),
                };
                let extra_refs: Vec<(&str, &str)> = extra_env
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect();
                let info = self.create_terminal(request, &extra_refs)?.info();
                self.plugins.dispatch_event(
                    "terminal.state_changed",
                    json!({"state": "created", "terminal": &info}),
                );
                serde_json::to_value(info)?
            }
            "terminal.list" => {
                let list: Vec<_> = self.terminals().values().map(|t| t.info()).collect();
                serde_json::to_value(list)?
            }
            "terminal.snapshot" => {
                serde_json::to_value(self.terminal(&target(params)?)?.snapshot())?
            }
            "terminal.attach" => {
                let params_grid = params["grid"].as_bool().unwrap_or(false);
                let terminal = self.terminal(&target(params)?)?;
                // A interface pede células; a CLI, bytes.
                let cells = params_grid;
                let (snapshot, updates) = terminal.attach();
                let id = terminal.id.clone();
                let mut sent = Vec::new();
                let mut result = serde_json::to_value(snapshot)?;
                if cells {
                    result["frame"] = serde_json::to_value(terminal.frame(&mut sent))?;
                }
                let out = client.out.clone();
                let task: Forward = if cells {
                    Box::pin(forward_grid(terminal, updates, out, sent))
                } else {
                    Box::pin(forward(terminal, updates, out))
                };
                return Ok((result, Some((id, task))));
            }
            "terminal.detach" => {
                if let Some(task) = client.attached.remove(&target(params)?) {
                    task.abort();
                }
                json!({})
            }
            "terminal.input" => {
                let input: Input = serde_json::from_value(params)?;
                self.terminal(&input.id)?
                    .input(BASE64.decode(input.data)?)?;
                json!({})
            }
            "terminal.scroll" => {
                let scroll: ScrollBy = serde_json::from_value(params)?;
                self.terminal(&scroll.id)?.scroll(scroll.lines);
                json!({})
            }
            "terminal.select" => {
                let at: Select = serde_json::from_value(params)?;
                self.terminal(&at.id)?
                    .select(at.col, at.row, at.right, at.clicks);
                json!({})
            }
            "terminal.selection" => {
                json!({"text": self.terminal(&target(params)?)?.selection()})
            }
            "terminal.resize" => {
                let resize: Resize = serde_json::from_value(params)?;
                self.terminal(&resize.id)?
                    .resize(resize.cols, resize.rows)?;
                json!({})
            }
            "terminal.kill" => {
                let id = target(params)?;
                let terminal = self.terminals().remove(&id).with_context(|| {
                    trf!("terminal não encontrado: {id}", "terminal not found: {id}")
                })?;
                spawn_blocking(move || terminal.discard()).await?;
                self.plugins.dispatch_event(
                    "terminal.state_changed",
                    json!({"state": "closed", "id": id}),
                );
                json!({})
            }
            "acp.thread_history" => {
                let id = params["thread_id"]
                    .as_str()
                    .context(tr!("faltou thread_id", "missing thread_id"))?;
                // Como no attach: a resposta traz o passado, os eventos o resto.
                let (result, events) = self.agents.history(self, id)?;
                let task: Forward = Box::pin(forward_events(events, client.out.clone(), id.into()));
                return Ok((result, Some((id.to_owned(), task))));
            }
            "acp.thread_rewind" => {
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "voltar a conversa é permitido apenas pela interface autenticada",
                        "rewinding the chat is only allowed from the authenticated interface"
                    )
                );
                self.agents.call(self, method, params)?
            }
            "acp.thread_rename" => {
                let id = params["thread_id"]
                    .as_str()
                    .context(tr!("faltou thread_id", "missing thread_id"))?;
                let title = params["title"]
                    .as_str()
                    .context(tr!("faltou title", "missing title"))?;
                self.agents.rename_thread(self, id, title)?
            }
            "acp.bot_work" | "acp.bot_work_action" => {
                ensure!(
                    client.role == ClientRole::Ui,
                    "Bot work requires authenticated UI"
                );
                if method == "acp.bot_work" {
                    self.agents.bot_work(
                        self,
                        params["thread_id"].as_str().context("missing thread_id")?,
                    )?
                } else if params["action"] == "code_run" {
                    self.agents.start_bot_code(self, &params).await?;
                    self.agents.bot_work(
                        self,
                        params["thread_id"].as_str().context("missing thread_id")?,
                    )?
                } else {
                    self.agents.bot_work_action(self, params)?
                }
            }
            "acp.bot_handoff_propose" => {
                client.role = ClientRole::Mcp;
                let mut params = crate::credentials::ZeroizeJson(params);
                let admission = self.agents.authenticate_mcp_delegation(&params.0)?;
                self.agents
                    .propose_bot_handoff(self, admission, &take_mcp_params(&mut params))?
            }
            "acp.bot_save_skill" => {
                client.role = ClientRole::Mcp;
                self.agents.save_bot_skill(self, &params, true)?
            }
            "acp.bot_get" | "acp.bot_update" => {
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "o perfil do bot só é editado pela interface autenticada",
                        "bot profiles are only edited from the authenticated interface"
                    )
                );
                self.agents.call(self, method, params)?
            }
            "acp.reserve_get" => self.agents.reserve_get(self),
            "acp.reserve_set" => {
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "escolha da reserva permitida apenas no canal privado herdado da UI",
                        "choosing the reserve is only allowed on the private channel inherited from the UI"
                    )
                );
                self.agents.reserve_set(self, &params)?
            }
            "acp.flux_status" => {
                crate::acp::flux_settings::status(&crate::acp::flux_settings::home(None))
            }
            "acp.flux_set_key" => {
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "o Flux experimental só é configurado pelo canal privado herdado da UI",
                        "Flux experimental is only configured on the private channel inherited from the UI"
                    )
                );
                let text = |name: &str| params[name].as_str().unwrap_or_default();
                let dir = crate::acp::flux_settings::home(None);
                crate::acp::flux_settings::set_key(
                    &dir,
                    text("provider"),
                    text("key"),
                    text("base_url"),
                )
                .await?;
                crate::acp::flux_settings::status(&dir)
            }
            "acp.flux_model_set" | "acp.flux_logout" => {
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "o Flux experimental só é configurado pelo canal privado herdado da UI",
                        "Flux experimental is only configured on the private channel inherited from the UI"
                    )
                );
                let dir = crate::acp::flux_settings::home(None);
                if method == "acp.flux_logout" {
                    crate::acp::flux_settings::logout(
                        &dir,
                        params["id"].as_str().unwrap_or_default(),
                    )?;
                } else {
                    crate::acp::flux_settings::set_model(&dir, params["model"].as_str())?;
                }
                crate::acp::flux_settings::status(&dir)
            }
            "acp.ask_question" => {
                client.role = ClientRole::Mcp;
                let daemon = Arc::clone(self);
                self.agents.ask_question(&daemon, params).await?
            }
            "acp.queue_message" => {
                client.role = ClientRole::Mcp;
                self.agents.queue_message(self, params)?
            }
            "acp.bot_remember" => {
                client.role = ClientRole::Mcp;
                self.agents.bot_remember(self, &params)?
            }
            "computer.action" => {
                client.role = ClientRole::Mcp;
                crate::computer::run(self, params).await?
            }
            "computer.always_get" => {
                json!({ "always": crate::acp::computer_always(&self.db()) })
            }
            "computer.always_set" => {
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "o computer use só é ativado pela interface",
                        "computer use is only turned on from the interface"
                    )
                );
                let always = params["always"].as_bool().context("faltou always")?;
                crate::acp::set_computer_always(&self.db(), always);
                json!({ "always": always })
            }
            "computer.stop" => {
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "só a interface para o controle do computador",
                        "only the interface stops computer control"
                    )
                );
                crate::computer::stop(self)?;
                json!({})
            }
            "acp.show_visual" => {
                client.role = ClientRole::Mcp;
                self.agents.show_visual(self, params)?
            }
            "acp.steps" => {
                client.role = ClientRole::Mcp;
                self.agents.steps(self, params)?
            }
            "acp.pin" => {
                client.role = ClientRole::Mcp;
                self.agents.pin(self, params)?
            }
            "acp.unpin" => {
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "só a interface dispensa um item fixado",
                        "only the interface dismisses a pinned item"
                    )
                );
                self.agents.unpin(self, params)?
            }
            "acp.request_credentials" => {
                ensure!(
                    self.ui_channel_active
                        .load(std::sync::atomic::Ordering::SeqCst),
                    tr!(
                        "execução de credenciais indisponível: nenhum canal autenticado herdado da UI conectado",
                        "credential execution unavailable: no authenticated channel inherited from the UI is connected"
                    )
                );
                if client.role != ClientRole::Ui {
                    client.role = ClientRole::Mcp;
                }
                let daemon = Arc::clone(self);
                self.agents.request_credentials(&daemon, params).await?
            }
            "acp.use_vault_credential" => {
                let is_ui = client.role == ClientRole::Ui;
                if !is_ui {
                    client.role = ClientRole::Mcp;
                }
                let daemon = Arc::clone(self);
                self.vault.use_credential(&daemon, params, is_ui).await?
            }
            "acp.submit_credentials" => {
                let mut params_guard = crate::credentials::ZeroizeJson(params);
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "autorização de credenciais permitida apenas no canal privado herdado da UI",
                        "authorizing credentials is only allowed on the private channel inherited from the UI"
                    )
                );
                let daemon = Arc::clone(self);
                let taken = std::mem::replace(&mut params_guard.0, Value::Null);
                self.agents.submit_credentials(&daemon, taken).await?
            }
            "acp.answer_question" => self.agents.call(self, method, params)?,
            "acp.cancel_credentials" => {
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "cancelamento de credenciais permitido apenas no canal privado herdado da UI",
                        "cancelling credentials is only allowed on the private channel inherited from the UI"
                    )
                );
                self.agents.call(self, method, params)?
            }
            "acp.approve_worktree" => {
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "aprovação de worktree permitida apenas no canal privado herdado da UI",
                        "worktree approval is only allowed on the private channel inherited from the UI"
                    )
                );
                self.agents.call(self, method, params)?
            }
            "acp.pending_worktree_approvals" => {
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "consulta de aprovações de worktree permitida apenas no canal privado herdado da UI",
                        "querying worktree approvals is only allowed on the private channel inherited from the UI"
                    )
                );
                self.agents.call(self, method, params)?
            }
            "acp.pending_credentials" => {
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "consulta de credenciais pendentes permitida apenas no canal privado herdado da UI",
                        "querying pending credentials is only allowed on the private channel inherited from the UI"
                    )
                );
                self.agents.call(self, method, params)?
            }
            "acp.delegate_task" | "acp.create_followup_task" => {
                let mut params = crate::credentials::ZeroizeJson(params);
                let admission = if client.role == ClientRole::Ui {
                    None
                } else {
                    client.role = ClientRole::Mcp;
                    Some(self.agents.authenticate_mcp_delegation(&params.0)?)
                };
                let params = take_mcp_params(&mut params);
                if method == "acp.delegate_task" {
                    self.agents.delegate_task(self, params, admission).await?
                } else {
                    self.agents.call(self, method, params)?
                }
            }
            "acp.bot_create" => {
                let mut params = crate::credentials::ZeroizeJson(params);
                // A tela também cria bots: não pode perder o papel de interface, e a conversa
                // que ela mostra como Flux Bot vale antes da primeira mensagem.
                if client.role == ClientRole::Ui {
                    let parent = params.0["parent_thread_id"]
                        .as_str()
                        .context(tr!("faltou parent_thread_id", "missing parent_thread_id"))?;
                    self.agents.register_global_assistant(self, parent)?;
                } else {
                    client.role = ClientRole::Mcp;
                    self.agents.authenticate_mcp_delegation(&params.0)?;
                }
                self.agents.create_bot(self, take_mcp_params(&mut params))?
            }
            _ if method.starts_with("acp.") => {
                if method == "acp.prompt"
                    && params.get("include_memory").and_then(Value::as_bool) == Some(true)
                {
                    ensure!(
                        client.role == ClientRole::Ui,
                        tr!(
                            "inclusão de memória no prompt permitida apenas pela interface autenticada",
                            "including memory in the prompt is only allowed from the authenticated interface"
                        )
                    );
                }
                if method == "acp.prompt" && params["global_assistant"] == true {
                    ensure!(
                        client.role == ClientRole::Ui,
                        "Flux Bot requer interface autenticada"
                    );
                    let thread_id = params["thread_id"]
                        .as_str()
                        .context(tr!("faltou thread_id", "missing thread_id"))?;
                    self.agents.register_global_assistant(self, thread_id)?;
                }
                // Citar o neo é a autorização, em qualquer conversa; só vale vinda da janela.
                if method == "acp.prompt"
                    && client.role == ClientRole::Ui
                    && params["text"]
                        .as_str()
                        .is_some_and(flux_protocol::neo_mention)
                    && let Some(thread) = params["thread_id"].as_str()
                {
                    crate::acp::set_browser_neo(&self.db(), thread, true)?;
                }
                if method == "acp.prompt"
                    && client.role == ClientRole::Ui
                    && params["text"]
                        .as_str()
                        .is_some_and(flux_protocol::computer_mention)
                    && let Some(thread) = params["thread_id"].as_str()
                {
                    let text = params["text"].as_str().unwrap_or_default();
                    self.computer.ask(thread, text);
                    // Citado no meio de uma resposta, vale já para ela.
                    if self.agents.running_turn(self, thread)?.is_some() {
                        crate::acp::set_computer_grant(&self.db(), thread, true);
                    }
                }
                self.agents.call(self, method, params)?
            }
            "plugin.github_install"
            | "plugin.github_check"
            | "plugin.github_update"
            | "plugin.apply_update"
            | "plugin.rollback" => {
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "instalação permitida apenas na interface",
                        "installation is only allowed from the interface"
                    )
                );
                let daemon = Arc::clone(self);
                let method = method.to_owned();
                spawn_blocking(move || daemon.plugins.call(&daemon, &method, params)).await??
            }
            _ if method.starts_with("plugin.") => self.plugins.call(self, method, params)?,
            "official.env" => {
                let guest = params["guest"].as_bool().unwrap_or(false);
                let invocation = self.browser.invocation(params["engine"].as_str(), guest)?;
                // Uso pelo agente: o app abre o painel e mostra a última ação.
                let action = params["action"].as_str().unwrap_or_default();
                let visible = ["open", "click", "dblclick", "fill", "type", "press"];
                // O painel mostra a sessão do usuário, não a de visitante.
                if !guest
                    && visible.contains(&action)
                    && invocation["env"]["AGENT_BROWSER_ENGINE"] == "chrome"
                {
                    self.plugins.emit("browser", json!({"action": action}));
                }
                invocation
            }
            "browser.watch" => {
                ensure!(
                    self.browser.live(),
                    tr!(
                        "o painel precisa do Navegador ativo com o Chrome",
                        "the panel needs the Browser active with Chrome"
                    )
                );
                let (input, received) = mpsc::channel(64);
                client.browser_input = Some(input);
                let guest = params["guest"].as_bool().unwrap_or(false);
                let stream = self.browser.stream_file(guest);
                let task = view::watch(stream, client.out.clone(), received);
                return Ok((json!({}), Some(("browser".into(), Box::pin(task)))));
            }
            "browser.unwatch" => {
                client.browser_input = None;
                if let Some(task) = client.attached.remove("browser") {
                    task.abort();
                }
                json!({})
            }
            "browser.input" => {
                let kinds = ["input_mouse", "input_keyboard", "input_insert_text"];
                ensure!(
                    params["type"].as_str().is_some_and(|t| kinds.contains(&t)),
                    "entrada desconhecida"
                );
                if let Some(input) = &client.browser_input {
                    // Fila cheia: descarta em vez de travar a conexão.
                    let _ = input.try_send(params.to_string());
                }
                json!({})
            }
            "browser.viewport" => {
                let (Some(width), Some(height)) =
                    (params["width"].as_u64(), params["height"].as_u64())
                else {
                    anyhow::bail!("tamanho do painel ausente");
                };
                let daemon = Arc::clone(self);
                spawn_blocking(move || {
                    if let Err(error) = daemon.browser.viewport(width, height) {
                        eprintln!("tamanho do navegador: {error:#}");
                    }
                });
                json!({})
            }
            // Responde já e avisa o fim por evento: uma página lenta não trava a entrada.
            "browser.navigate" => {
                // Senha salva só é preenchida a pedido da interface.
                ensure!(
                    params["action"] != "login" || client.role == ClientRole::Ui,
                    tr!(
                        "login salvo: apenas pela interface autenticada",
                        "saved login: authenticated interface only"
                    )
                );
                let daemon = Arc::clone(self);
                let out = client.out.clone();
                let action = params["action"].clone();
                let task = async move {
                    let done = spawn_blocking(move || {
                        daemon.browser.navigate(
                            params["action"].as_str().unwrap_or_default(),
                            params["url"].as_str().unwrap_or_default(),
                            params["guest"].as_bool().unwrap_or(false),
                        )
                    })
                    .await;
                    let error = match done {
                        Ok(Ok(())) => Value::Null,
                        Ok(Err(error)) => format!("{error:#}").into(),
                        Err(error) => error.to_string().into(),
                    };
                    let message = json!({"jsonrpc": "2.0", "method": "browser.navigated",
                        "params": {"error": error, "action": action}});
                    let _ = out.send(message).await;
                };
                return Ok((json!({}), Some(("browser-nav".into(), Box::pin(task)))));
            }
            "official.list" => serde_json::to_value([self.browser.status()])?,
            "official.browser_data" | "official.browser_import" | "official.browser_clear" => {
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "dados do navegador: apenas pela interface autenticada",
                        "browser data: authenticated interface only"
                    )
                );
                let daemon = Arc::clone(self);
                let method = method.to_owned();
                spawn_blocking(move || -> Result<Value> {
                    Ok(match method.as_str() {
                        "official.browser_import" => serde_json::to_value(
                            daemon.browser.import(
                                params["source"]
                                    .as_str()
                                    .context(tr!("faltou o navegador", "missing the browser"))?,
                            )?,
                        )?,
                        "official.browser_clear" => {
                            daemon.browser.clear_logins()?;
                            json!({})
                        }
                        _ => serde_json::to_value(daemon.browser.data())?,
                    })
                })
                .await??
            }
            "bot.browser_access" => {
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "autorização apenas pela interface autenticada",
                        "authorization only from the authenticated interface"
                    )
                );
                let thread = params["thread_id"]
                    .as_str()
                    .context(tr!("faltou thread_id", "missing thread_id"))?;
                if let Some(allow) = params["allow"].as_bool() {
                    crate::acp::set_browser_access(&self.db(), thread, allow)?;
                }
                if let Some(neo) = params["neo"].as_bool() {
                    crate::acp::set_browser_neo(&self.db(), thread, neo)?;
                    // As ferramentas do neo entram ao abrir a sessão do agente.
                    self.agents.restart_when_idle(thread);
                }
                let db = self.db();
                json!({
                    "thread_id": thread,
                    "allow": crate::acp::browser_access(&db, thread),
                    "neo": crate::acp::browser_neo(&db, thread),
                })
            }
            "official.install" | "official.cancel" | "official.enable" | "official.engine"
            | "official.remove" => {
                if params["id"] != official::BROWSER_ID {
                    anyhow::bail!("plugin oficial desconhecido");
                }
                match method {
                    // Sem `engine`, o Chrome: é o marcado por padrão no cartão.
                    "official.install" => self.browser.install(official::Engine::parse(
                        params["engine"].as_str().unwrap_or("chrome"),
                    )?)?,
                    "official.engine" => self.browser.set_engine(official::Engine::parse(
                        params["engine"].as_str().unwrap_or(""),
                    )?)?,
                    "official.cancel" => self.browser.cancel(),
                    "official.enable" => self.browser.set_enabled(
                        official::Engine::parse(
                            params["engine"]
                                .as_str()
                                .unwrap_or(&self.browser.status().engine),
                        )?,
                        params["enabled"].as_bool().unwrap_or(false),
                    )?,
                    _ => self.browser.remove()?,
                }
                serde_json::to_value([self.browser.status()])?
            }
            "tools.list" => {
                if client.role == ClientRole::Ui && params["check"].as_bool() == Some(true) {
                    self.tools.check();
                }
                serde_json::to_value(self.tools.list())?
            }
            "tools.install" | "tools.update" | "tools.cancel" => {
                // Só a janela: um agente não instala programas por este caminho.
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "somente a interface do Flux instala agentes",
                        "only the Flux interface installs agents"
                    )
                );
                let id = params["id"].as_str().unwrap_or("");
                match method {
                    "tools.install" => self.tools.install(id)?,
                    "tools.update" => self.tools.update(id)?,
                    _ => self.tools.cancel(id),
                }
                serde_json::to_value(self.tools.list())?
            }
            "orchestrator.list" => {
                let dir = orchestrator::orchestrators_dir(&self.paths.config);
                serde_json::to_value(orchestrator::load_all(&dir))?
            }
            "orchestrator.reload" => {
                let dir = orchestrator::orchestrators_dir(&self.paths.config);
                let list = orchestrator::load_all(&dir);
                self.orchestrators.emit_reloaded(&list);
                serde_json::to_value(list)?
            }
            "orchestrator.delete" => {
                let id = params["id"]
                    .as_str()
                    .context(tr!("faltou id", "missing id"))?;
                let dir = orchestrator::orchestrators_dir(&self.paths.config);
                orchestrator::delete(&dir, id)?;
                let list = orchestrator::load_all(&dir);
                self.orchestrators.emit_reloaded(&list);
                serde_json::to_value(list)?
            }
            "memory.list" => {
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "consulta de memória permitida apenas pela interface autenticada",
                        "querying memory is only allowed from the authenticated interface"
                    )
                );
                let scope = match params.get("scope").and_then(Value::as_str) {
                    Some(raw) if !raw.is_empty() => {
                        Some(flux_protocol::MemoryScope::parse(raw).with_context(|| {
                            trf!(
                                "escopo de memória inválido: {raw}",
                                "invalid memory scope: {raw}"
                            )
                        })?)
                    }
                    _ => None,
                };
                let project_id = params.get("project_id").and_then(Value::as_str);
                let query = params.get("query").and_then(Value::as_str);
                let entries = memory::list(&self.db(), scope, project_id, query)?;
                serde_json::to_value(entries)?
            }
            "memory.create" => {
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "criação de memória permitida apenas pela interface autenticada",
                        "creating memory is only allowed from the authenticated interface"
                    )
                );
                let scope_raw = params["scope"]
                    .as_str()
                    .context(tr!("faltou scope", "missing scope"))?;
                let scope = flux_protocol::MemoryScope::parse(scope_raw).with_context(|| {
                    trf!(
                        "escopo de memória inválido: {scope_raw}",
                        "invalid memory scope: {scope_raw}"
                    )
                })?;
                let project_id = params.get("project_id").and_then(Value::as_str);
                let content = params["content"]
                    .as_str()
                    .context(tr!("faltou content", "missing content"))?;
                let confirmed = params
                    .get("confirmed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let entry = memory::create(&self.db(), scope, project_id, content, confirmed)?;
                self.memories.emit_updated();
                serde_json::to_value(entry)?
            }
            "memory.update" => {
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "edição de memória permitida apenas pela interface autenticada",
                        "editing memory is only allowed from the authenticated interface"
                    )
                );
                let id = params["id"]
                    .as_str()
                    .context(tr!("faltou id", "missing id"))?;
                let content = params["content"]
                    .as_str()
                    .context(tr!("faltou content", "missing content"))?;
                let confirmed = params
                    .get("confirmed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let entry = memory::update(&self.db(), id, content, confirmed)?;
                self.memories.emit_updated();
                serde_json::to_value(entry)?
            }
            "memory.delete" => {
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "exclusão de memória permitida apenas pela interface autenticada",
                        "deleting memory is only allowed from the authenticated interface"
                    )
                );
                let id = params["id"]
                    .as_str()
                    .context(tr!("faltou id", "missing id"))?;
                memory::delete(&self.db(), id)?;
                self.memories.emit_updated();
                json!({})
            }
            _ if method.starts_with("vault.") => {
                let mut params_guard = crate::credentials::ZeroizeJson(params);
                ensure!(
                    client.role == ClientRole::Ui,
                    tr!(
                        "acesso ao cofre permitido apenas no canal privado herdado da UI",
                        "vault access is only allowed on the private channel inherited from the UI"
                    )
                );
                let daemon = Arc::clone(self);
                let taken = std::mem::replace(&mut params_guard.0, Value::Null);
                self.vault.call(&daemon, method, taken).await?
            }
            _ => bail!(trf!(
                "método desconhecido: {method}",
                "unknown method: {method}"
            )),
        };
        Ok((result, None))
    }

    pub(crate) fn create_terminal(
        &self,
        request: CreateTerminal,
        extra_env: &[(&str, &str)],
    ) -> Result<Arc<Terminal>> {
        ensure!(
            self.terminals().len() < MAX_TERMINALS,
            trf!(
                "limite de {MAX_TERMINALS} terminais",
                "limit of {MAX_TERMINALS} terminals"
            )
        );
        let config = self.config.read().unwrap_or_else(|e| e.into_inner());
        let settings = Settings {
            scrollback_lines: config.terminal.scrollback_lines.min(100_000) as usize,
            max_scrollback_bytes: u64::from(config.terminal.max_scrollback_mb) * 1024 * 1024,
            idle_threshold: Duration::from_millis(config.terminal.idle_threshold_ms),
            osc_7501: config.terminal.osc_7501_enabled,
        };
        // Único entre reinícios do daemon, para não reaproveitar logs.
        let seconds = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let id = format!(
            "term_{seconds:x}_{}",
            self.next_id.fetch_add(1, Ordering::Relaxed)
        );
        let socket = self.socket();
        let mut env: Vec<(&str, &Path)> = vec![("FLUX_SOCKET", &socket)];
        env.extend(extra_env.iter().map(|(k, v)| (*k, Path::new(*v))));
        let terminal = Terminal::spawn(
            id.clone(),
            request,
            &config.general.default_shell,
            &env,
            &self.paths.scrollback,
            settings,
        )?;
        self.terminals().insert(id, Arc::clone(&terminal));
        Ok(terminal)
    }
}

/// Pasta que o painel está mostrando: a do workspace ou outra worktree do mesmo
/// repositório. Quem age é a mesma que foi vista.
fn panel_dir(workspace: &Path, dir: Option<&str>) -> Result<PathBuf> {
    let Some(dir) = dir else {
        return Ok(workspace.to_owned());
    };
    let repo = crate::git::common_dir(Path::new(dir));
    ensure!(
        repo.is_some() && repo == crate::git::common_dir(workspace),
        tr!(
            "a pasta não é deste repositório",
            "the folder does not belong to this repository"
        )
    );
    Ok(PathBuf::from(dir))
}

type Forward = std::pin::Pin<Box<dyn Future<Output = ()> + Send>>;

/// Repassa saída e estado de um terminal para um cliente conectado.
async fn forward(
    terminal: Arc<Terminal>,
    mut updates: tokio::sync::broadcast::Receiver<Update>,
    out: mpsc::Sender<Value>,
) {
    let event =
        |method: &str, params: Value| json!({"jsonrpc": "2.0", "method": method, "params": params});
    let output = |bytes: &[u8]| {
        event(
            "terminal.output",
            json!({"id": terminal.id, "data": BASE64.encode(bytes)}),
        )
    };
    loop {
        let message = match updates.recv().await {
            Ok(Update::Output(bytes)) => output(&bytes),
            Ok(Update::State(info)) => event("terminal.state_changed", json!(info)),
            // Cliente lento: redesenha a tela em vez de entregar saída com buracos.
            Err(RecvError::Lagged(_)) => {
                let (snapshot, receiver) = terminal.attach();
                updates = receiver;
                output(snapshot.ansi.as_bytes())
            }
            Err(RecvError::Closed) => break,
        };
        if out.send(message).await.is_err() {
            break;
        }
    }
}

/// Repassa os eventos de uma thread de agente.
async fn forward_events(
    mut events: tokio::sync::broadcast::Receiver<Value>,
    out: mpsc::Sender<Value>,
    thread_id: String,
) {
    loop {
        let params = match events.recv().await {
            Ok(params) => params,
            // Cliente lento: que recarregue o histórico.
            Err(RecvError::Lagged(_)) => json!({"thread_id": thread_id, "kind": "resync"}),
            Err(RecvError::Closed) => break,
        };
        let message = json!({"jsonrpc": "2.0", "method": "acp.event", "params": params});
        if out.send(message).await.is_err() {
            break;
        }
    }
}

/// Como `forward`, mas com células: agrupa rajadas num único quadro.
async fn forward_grid(
    terminal: Arc<Terminal>,
    mut updates: tokio::sync::broadcast::Receiver<Update>,
    out: mpsc::Sender<Value>,
    mut sent: Vec<Vec<flux_protocol::Run>>,
) {
    loop {
        match updates.recv().await {
            Ok(Update::State(_)) => continue,
            Ok(Update::Output(_)) => tokio::time::sleep(Duration::from_millis(8)).await,
            Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => break,
        }
        // O quadro reflete o estado atual: o que está na fila já está nele.
        updates = updates.resubscribe();
        let frame = terminal.frame(&mut sent);
        let message = json!({"jsonrpc": "2.0", "method": "terminal.grid", "params": frame});
        if out.send(message).await.is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use rusqlite::params;

    fn test_daemon(root: &Path) -> (Arc<Daemon>, String) {
        let conn = db::open(&root.join("flux.db")).unwrap();
        let paths = Paths {
            config: root.join("config"),
            scrollback: root.join("scrollback"),
            runtime: root.join("runtime"),
            worktrees: root.join("worktrees"),
        };
        let daemon = Daemon::new(paths, Config::default(), conn);
        let ws_dir = root.join("repo");
        fs::create_dir_all(&ws_dir).unwrap();
        fs::write(ws_dir.join("shared.txt"), "v0\n").unwrap();
        daemon
            .workspace_call("project.add", json!({"path": ws_dir}))
            .unwrap();
        let list = daemon.workspace_call("workspace.list", json!({})).unwrap();
        let ws_id = list[0]["id"].as_str().unwrap().to_owned();
        (daemon, ws_id)
    }

    #[test]
    fn an_empty_chat_moves_to_the_worktree_of_the_chosen_branch() {
        let root = tempfile::tempdir().unwrap();
        let (daemon, main) = test_daemon(root.path());
        test_bot_provider(&daemon);
        let repo = root.path().join("repo");
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "{args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["add", "."]);
        git(&["commit", "-qm", "a"]);
        git(&["branch", "feat/x"]);
        // Alteração sem commit na pasta do projeto: antes impedia a troca.
        fs::write(repo.join("shared.txt"), "v1\n").unwrap();
        let thread = test_thread(&daemon, &main, false);
        let choose = |branch: Option<&str>| {
            daemon.agents.call(
                &daemon,
                "acp.thread_set_branch",
                json!({"thread_id": thread, "branch": branch}),
            )
        };

        let moved = choose(Some("feat/x")).unwrap();
        assert_eq!(moved["created"], true);
        assert_eq!(moved["workspace"]["branch"], "feat/x");
        let first = PathBuf::from(moved["workspace"]["path"].as_str().unwrap());
        assert!(first.exists());

        // A principal está presa na pasta do projeto: sai uma branch a partir dela.
        let other = choose(Some("main")).unwrap();
        assert_ne!(other["workspace"]["branch"], "main");
        assert!(!first.exists(), "a worktree sem conversa é apagada");
        assert_eq!(fs::read_to_string(repo.join("shared.txt")).unwrap(), "v1\n");

        assert_eq!(choose(None).unwrap()["workspace"]["id"], main.as_str());
        daemon
            .db()
            .execute(
                "INSERT INTO agent_turns (id, thread_id, turn_number, user_prompt, status, started_at)
                 VALUES ('turn', ?1, 1, 'oi', 'completed', 0)",
                [&thread],
            )
            .unwrap();
        assert!(choose(Some("feat/x")).is_err());
    }

    #[test]
    fn deleting_the_last_chat_removes_only_a_clean_flux_worktree() {
        let root = tempfile::tempdir().unwrap();
        let (daemon, main) = test_daemon(root.path());
        test_bot_provider(&daemon);
        let repo = root.path().join("repo");
        for args in [
            &["init", "-q"][..],
            &["add", "."],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "a",
            ],
        ] {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        }
        let project =
            daemon.workspace_call("workspace.list", json!({})).unwrap()[0]["project_id"].clone();
        let create = |name: &str| {
            let created = daemon
                .workspace_call(
                    "workspace.create",
                    json!({"project_id": project, "name": name, "use_worktree": true}),
                )
                .unwrap();
            let id = created["id"].as_str().unwrap().to_owned();
            (id, PathBuf::from(created["path"].as_str().unwrap()))
        };
        let delete = |thread: String| {
            daemon
                .agents
                .call(&daemon, "acp.thread_delete", json!({"thread_id": thread}))
                .unwrap();
        };

        let (clean, clean_path) = create("limpa");
        let first = test_thread(&daemon, &clean, false);
        let second = test_thread(&daemon, &clean, false);
        delete(first);
        assert!(clean_path.exists(), "ainda há uma conversa");
        delete(second);
        assert!(!clean_path.exists());
        assert!(workspace::find(&daemon.db(), &clean).is_err());

        let (dirty, dirty_path) = create("suja");
        fs::write(dirty_path.join("novo.txt"), "x").unwrap();
        delete(test_thread(&daemon, &dirty, false));
        assert!(dirty_path.join("novo.txt").exists());

        // Um `.env` editado na cópia só existe ali: a pasta fica.
        fs::write(repo.join(".git/info/exclude"), ".env\n").unwrap();
        fs::write(repo.join(".env"), "A=1").unwrap();
        let (edited, edited_path) = create("env");
        fs::write(edited_path.join(".env"), "A=2").unwrap();
        delete(test_thread(&daemon, &edited, false));
        assert!(edited_path.join(".env").exists());

        delete(test_thread(&daemon, &main, false));
        assert!(repo.join("shared.txt").exists());
    }

    #[test]
    fn the_panel_shows_the_whole_branch_only_for_folders_of_the_same_repository() {
        let root = tempfile::tempdir().unwrap();
        let (daemon, main) = test_daemon(root.path());
        let repo = root.path().join("repo");
        let git = |dir: &Path, args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "{args:?}");
        };
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "a"]);
        let other = root.path().join("outra");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/x",
                other.to_str().unwrap(),
            ],
        );
        fs::write(other.join("feito.txt"), "um\n").unwrap();
        git(&other, &["add", "."]);
        git(&other, &["commit", "-qm", "b"]);
        fs::write(other.join("novo.txt"), "dois\n").unwrap();

        let diff = |dir: &str, scope: &str| {
            daemon.workspace_call(
                "workspace.diff",
                json!({"workspace_id": main, "dir": dir, "scope": scope}),
            )
        };
        let patch = diff(other.to_str().unwrap(), "branch").unwrap()["patch"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            patch.contains("feito.txt") && patch.contains("novo.txt"),
            "{patch}"
        );
        let status = crate::git::branch_status(&other).unwrap();
        let paths: Vec<_> = status.changes.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(paths, ["feito.txt", "novo.txt"]);
        // Na principal, sem diferença dela mesma.
        assert!(crate::git::branch_status(&repo).unwrap().changes.is_empty());

        let outside = tempfile::tempdir().unwrap();
        git(outside.path(), &["init", "-q"]);
        assert!(diff(outside.path().to_str().unwrap(), "branch").is_err());
    }

    fn test_rpc_client(role: ClientRole) -> Client {
        Client {
            out: mpsc::channel(8).0,
            attached: HashMap::new(),
            browser_input: None,
            role,
            peer: None,
        }
    }

    fn test_thread(daemon: &Arc<Daemon>, workspace: &str, bot: bool) -> String {
        let thread = daemon
            .agents
            .call(
                daemon,
                "acp.thread_create",
                json!({"workspace_id":workspace,"provider_id":"bot-test","mode":"ask"}),
            )
            .unwrap();
        let id = thread["id"].as_str().unwrap();
        if bot {
            daemon
                .db()
                .execute(
                    "INSERT INTO agent_bots(thread_id,instructions) VALUES(?1,'Teste')",
                    [id],
                )
                .unwrap();
        }
        id.to_owned()
    }

    fn test_bot_provider(daemon: &Daemon) {
        daemon.config.write().unwrap().acp.providers.insert(
            "bot-test".into(),
            crate::config::Provider {
                command: vec!["/bin/true".into()],
            },
        );
    }

    #[tokio::test]
    async fn delegation_rpcs_require_the_actual_parent_and_allow_authenticated_requests() {
        let dir = tempfile::tempdir().unwrap();
        let (daemon, ws) = test_daemon(dir.path());
        test_bot_provider(&daemon);
        let source = test_thread(&daemon, &ws, true);
        let target = test_thread(&daemon, &ws, true);
        let assistant = test_thread(&daemon, &ws, false);
        daemon
            .agents
            .register_global_assistant(&daemon, &assistant)
            .unwrap();
        let (target_key, _target_lease, _target_commands) =
            daemon.agents.bind_test_rpc_session(&daemon, &target);
        let (assistant_key, assistant_lease, _assistant_commands) =
            daemon.agents.bind_test_rpc_session(&daemon, &assistant);
        let mut mcp = test_rpc_client(ClientRole::Mcp);
        let mut ui = test_rpc_client(ClientRole::Ui);
        let handoff = json!({"thread_id":source,"target_thread_id":target,"action":"delegate","task":"Relatório","request_key":"test-rpc"});
        assert!(
            daemon
                .call("acp.bot_work_action", handoff.clone(), &mut mcp)
                .await
                .is_err()
        );
        let (work, _) = daemon
            .call("acp.bot_work_action", handoff, &mut ui)
            .await
            .unwrap();
        assert_eq!(work["delegations"][0]["status"], "running");

        for method in [
            "acp.delegate_task",
            "acp.create_followup_task",
            "acp.bot_create",
        ] {
            let forged = json!({"parent_thread_id":assistant,"thread_id":target,"mcp_delegation_key":target_key,
                "task":"x","provider":"bot-test","mode":"async","prompt":"x","name":"x"});
            let error = daemon.call(method, forged, &mut mcp).await.err().unwrap();
            assert!(
                error
                    .to_string()
                    .contains("requires an authenticated session")
            );
            let missing = json!({"parent_thread_id":assistant,"task":"x","provider":"bot-test","prompt":"x","name":"x"});
            assert!(daemon.call(method, missing, &mut mcp).await.is_err());
        }
        for (method, params) in [
            (
                "acp.delegate_task",
                json!({"task":"x","provider":"bot-test","mode":"async"}),
            ),
            (
                "acp.create_followup_task",
                json!({"prompt":"x","use_worktree":true}),
            ),
        ] {
            let mut reserved = params.clone();
            reserved["parent_thread_id"] = json!(target);
            reserved["mcp_delegation_key"] = json!(target_key);
            assert!(
                daemon
                    .call(method, reserved, &mut mcp)
                    .await
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("active handoff")
            );
            let mut legitimate = params;
            legitimate["parent_thread_id"] = json!(assistant);
            legitimate["mcp_delegation_key"] = json!(assistant_key);
            assert!(
                daemon.call(method, legitimate, &mut mcp).await.is_ok(),
                "{method}"
            );
        }
        let create = json!({"parent_thread_id":assistant,"mcp_delegation_key":assistant_key,"name":"Bot autenticado","instructions":"Leia o projeto."});
        assert!(
            daemon
                .call("acp.bot_create", create.clone(), &mut mcp)
                .await
                .is_ok()
        );
        drop(assistant_lease);
        assert!(
            daemon
                .call("acp.bot_create", create, &mut mcp)
                .await
                .err()
                .unwrap()
                .to_string()
                .contains("requires an authenticated session")
        );
    }

    #[tokio::test]
    async fn owner_removal_refused_by_handoff_preserves_credentials_and_terminal() {
        let dir = tempfile::tempdir().unwrap();
        let (daemon, ws) = test_daemon(dir.path());
        test_bot_provider(&daemon);
        let repo = dir.path().join("repo");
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
        let pid = workspace::find(&daemon.db(), &ws).unwrap().project_id;
        let wt = daemon
            .workspace_call(
                "workspace.create",
                json!({"project_id":pid,"name":"bot","use_worktree":true}),
            )
            .unwrap();
        let wt_id = wt["id"].as_str().unwrap();
        let source = test_thread(&daemon, wt_id, true);
        let target = test_thread(&daemon, wt_id, true);
        let (_key, _lease, _commands) = daemon.agents.bind_test_rpc_session(&daemon, &target);
        let mut ui = test_rpc_client(ClientRole::Ui);
        daemon.call("acp.bot_work_action", json!({"thread_id":source,"target_thread_id":target,"action":"delegate","task":"Relatório","request_key":"owner-removal"}), &mut ui).await.unwrap();
        // Sem D-Bus: a entrada seria removida imediatamente se a exclusão chegasse ao cofre.
        daemon.db().execute("INSERT INTO vault_entries(id,name,scope,project_id,allowed_providers,destination,command_json,fields_json,policy,secret_deleted,created_at,updated_at)
            VALUES('vlt_test','Teste','project',?1,'[]','test','[]','[]','ask',1,0,0)", [&pid]).unwrap();
        let (terminal, _) = daemon
            .call(
                "terminal.create",
                json!({"workspace_id":wt_id,"command":["/bin/sleep","60"]}),
                &mut ui,
            )
            .await
            .unwrap();
        let terminal_id = terminal["id"].as_str().unwrap();
        for (method, params) in [
            (
                "project.remove",
                json!({"project_id":pid,"force":true,"delete_credentials":true}),
            ),
            (
                "workspace.remove",
                json!({"workspace_id":wt_id,"force":true}),
            ),
        ] {
            let err = daemon.call(method, params, &mut ui).await.err().unwrap();
            assert!(err.to_string().contains("active handoff"), "{err:#}");
            assert!(
                daemon
                    .terminal(terminal_id)
                    .unwrap()
                    .info()
                    .exit_code
                    .is_none()
            );
            assert!(Path::new(wt["path"].as_str().unwrap()).is_dir());
            let policy: String = daemon
                .db()
                .query_row(
                    "SELECT policy FROM vault_entries WHERE id='vlt_test'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(policy, "ask");
        }
        daemon.terminal(terminal_id).unwrap().discard();
    }

    #[tokio::test]
    async fn flux_bot_uses_registered_project_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let (daemon, home_workspace) = test_daemon(dir.path());
        daemon.config.write().unwrap().acp.providers.insert(
            "bot-test".into(),
            crate::config::Provider {
                command: vec!["/bin/true".into()],
            },
        );
        let target_root = dir.path().join("target-project");
        fs::create_dir_all(&target_root).unwrap();
        let target = daemon
            .workspace_call("project.add", json!({"path": target_root}))
            .unwrap();
        let target_id = target["id"].as_str().unwrap();
        let target_workspace = crate::workspace::main_for_project(&daemon.db(), target_id).unwrap();
        let parent = daemon
            .agents
            .call(
                &daemon,
                "acp.thread_create",
                json!({"workspace_id": home_workspace, "provider_id": "bot-test"}),
            )
            .unwrap();
        let parent_id = parent["id"].as_str().unwrap();
        let bot_request = json!({
            "parent_thread_id": parent_id, "name": "Flux X", "instructions": "Agrupe comentários.",
            "project_id": target_id
        });
        assert!(
            daemon
                .agents
                .create_bot(&daemon, bot_request.clone())
                .is_err()
        );
        daemon
            .agents
            .register_global_assistant(&daemon, parent_id)
            .unwrap();
        let bot = daemon.agents.create_bot(&daemon, bot_request).unwrap();
        assert_eq!(bot["title"], "Flux X");
        assert_eq!(bot["workspace_id"], target_workspace.id);
        assert_eq!(bot["mode"], "ask");
        let bots = daemon
            .agents
            .call(&daemon, "acp.bot_list", json!({}))
            .unwrap();
        assert_eq!(bots, json!([bot]));
        let instructions: String = daemon
            .db()
            .query_row(
                "SELECT instructions FROM agent_bots WHERE thread_id = ?1",
                [bots[0]["id"].as_str().unwrap()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(instructions, "Agrupe comentários.");

        // O bot anota na própria memória, mas não reescreve as instruções que já tem.
        let id = bots[0]["id"].as_str().unwrap();
        let agents = &daemon.agents;
        agents
            .bot_remember(
                &daemon,
                &json!({"thread_id": id, "note": "Prefere PRs curtos."}),
            )
            .unwrap();
        assert!(
            agents
                .bot_remember(
                    &daemon,
                    &json!({"thread_id": id, "instructions": "Outra coisa."})
                )
                .is_err()
        );
        assert!(
            agents
                .bot_remember(
                    &daemon,
                    &json!({"thread_id": parent_id, "note": "Não é bot."})
                )
                .is_err()
        );
        let profile = agents
            .call(&daemon, "acp.bot_get", json!({"thread_id": id}))
            .unwrap();
        assert_eq!(profile["memory"], "- Prefere PRs curtos.");
        assert_eq!(profile["instructions"], "Agrupe comentários.");

        // Um bot sem instruções as grava uma vez, na entrevista inicial.
        let blank = agents
            .create_bot(
                &daemon,
                json!({"parent_thread_id": parent_id, "name": "Novo"}),
            )
            .unwrap();
        let blank = blank["id"].as_str().unwrap();
        agents
            .bot_remember(
                &daemon,
                &json!({"thread_id": blank, "role": "Revisor", "instructions": "Revise PRs."}),
            )
            .unwrap();
        agents
            .call(
                &daemon,
                "acp.bot_update",
                json!({"thread_id": blank, "name": "Revisor", "role": "", "instructions": "x", "memory": ""}),
            )
            .unwrap();
        assert_eq!(
            agents
                .call(&daemon, "acp.bot_get", json!({"thread_id": blank}))
                .unwrap()["instructions"],
            "x"
        );
        // Troca de projeto: valida antes de alterar e mantém o perfil.
        let edit = json!({"thread_id": blank, "name": "Revisor", "role": "Revisão",
            "instructions": "Revise PRs.", "memory": "- Respostas curtas.", "project_id": target_id});
        let mut invalid = edit.clone();
        invalid["project_id"] = json!("inexistente");
        assert!(agents.call(&daemon, "acp.bot_update", invalid).is_err());
        agents
            .call(&daemon, "acp.bot_update", edit.clone())
            .unwrap();
        let moved = agents.call(&daemon, "acp.bot_list", json!({})).unwrap();
        assert_eq!(
            moved
                .as_array()
                .unwrap()
                .iter()
                .find(|b| b["id"] == blank)
                .unwrap()["workspace_id"],
            target_workspace.id
        );
        assert_eq!(
            agents
                .call(&daemon, "acp.bot_get", json!({"thread_id": blank}))
                .unwrap()["memory"],
            "- Respostas curtas."
        );
        let mut home = edit;
        home["project_id"] = Value::Null;
        agents.call(&daemon, "acp.bot_update", home).unwrap();
        let moved = agents.call(&daemon, "acp.bot_list", json!({})).unwrap();
        assert_eq!(
            moved
                .as_array()
                .unwrap()
                .iter()
                .find(|b| b["id"] == blank)
                .unwrap()["workspace_id"],
            home_workspace
        );
        agents
            .call(&daemon, "acp.thread_delete", json!({"thread_id": blank}))
            .unwrap();

        // O primeiro pedido dá título a uma conversa comum, nunca renomeia o bot.
        let bot_id = bot["id"].as_str().unwrap();
        daemon
            .agents
            .call(
                &daemon,
                "acp.prompt",
                json!({"thread_id": bot_id, "text": "Rode os testes."}),
            )
            .unwrap();
        let bots = daemon
            .agents
            .call(&daemon, "acp.bot_list", json!({}))
            .unwrap();
        assert_eq!(bots[0]["title"], "Flux X");

        // Nova conversa: só depois do turno, e marcando onde o contexto recomeça.
        let new_session = |thread: &str| {
            daemon.agents.call(
                &daemon,
                "acp.thread_new_session",
                json!({"thread_id": thread}),
            )
        };
        assert!(
            daemon
                .agents
                .call(
                    &daemon,
                    "acp.bot_update",
                    json!({
                        "thread_id": bot_id, "name": "Não deve mudar", "role": "",
                        "instructions": "", "memory": "", "project_id": null
                    })
                )
                .is_err()
        );
        assert_eq!(
            daemon
                .agents
                .call(&daemon, "acp.bot_get", json!({"thread_id": bot_id}))
                .unwrap()["instructions"],
            "Agrupe comentários."
        );
        assert!(new_session(bot_id).is_err());
        assert_eq!(new_session(parent_id).unwrap()["context_from"], 1);

        let delegated = daemon.agents.delegate_task(&daemon, json!({
            "parent_thread_id": parent_id, "provider": "bot-test", "task": "Verifique o projeto.",
            "mode": "async", "project_id": target_id
        }), None).await.unwrap();
        assert_eq!(delegated["project_id"], target_id);
        let child_id = delegated["child_thread_id"].as_str().unwrap();
        let child = daemon.agents.caller_and_origin(&daemon, child_id).unwrap();
        assert_eq!(child.workspace_id, target_workspace.id);
        assert_eq!(child.workspace_path, target_root);
    }

    #[tokio::test]
    async fn bot_work_keeps_skills_isolated_and_records_missed_and_manual_runs() {
        let dir = tempfile::tempdir().unwrap();
        let (daemon, ws) = test_daemon(dir.path());
        daemon.config.write().unwrap().acp.providers.insert(
            "bot-test".into(),
            crate::config::Provider {
                command: vec!["/bin/true".into()],
            },
        );
        let hub = &daemon.agents;
        let parent = hub
            .call(
                &daemon,
                "acp.thread_create",
                json!({"workspace_id":ws,"provider_id":"bot-test"}),
            )
            .unwrap();
        let parent = parent["id"].as_str().unwrap();
        hub.register_global_assistant(&daemon, parent).unwrap();
        let bot = hub.create_bot(&daemon,json!({"parent_thread_id":parent,"name":"Resumo","instructions":"Resuma o projeto."})).unwrap();
        let id = bot["id"].as_str().unwrap();
        let other = hub
            .create_bot(&daemon, json!({"parent_thread_id":parent,"name":"Outro"}))
            .unwrap();
        let other = other["id"].as_str().unwrap();
        hub.save_bot_skill(
            &daemon,
            &json!({"thread_id":id,"name":"Resumo curto","instructions":"Use cinco linhas."}),
            true,
        )
        .unwrap();
        let work = hub.bot_work(&daemon, id).unwrap();
        assert_eq!(work["skills"][0]["enabled"], false);
        assert_eq!(hub.bot_work(&daemon, other).unwrap()["skills"], json!([]));
        assert!(
            hub.save_bot_skill(
                &daemon,
                &json!({"thread_id":parent,"name":"x","instructions":"x"}),
                false
            )
            .is_err()
        );
        assert!(hub.save_bot_skill(&daemon,&json!({"thread_id":id,"name":"token","instructions":"ghp_000000000000000000000000000000000000"}),false).is_err());
        let skill = work["skills"][0]["id"].clone();
        hub.bot_work_action(
            &daemon,
            json!({"thread_id":id,"action":"skill_toggle","id":skill}),
        )
        .unwrap();
        let work = hub.bot_work_action(&daemon,json!({"thread_id":id,"action":"routine_save","name":"Resumo diário","prompt":"Revise git e entregue um relatório.","minute_of_day":570})).unwrap();
        let routine = work["routines"][0]["id"].as_str().unwrap();
        assert!(hub.bot_work_action(&daemon,json!({"thread_id":id,"action":"routine_save","name":"Inválida","prompt":"x","minute_of_day":1440})).is_err());
        // Edição não duplica rotinas nem permite alterar as de outro bot.
        let edited = hub.bot_work_action(&daemon,json!({"thread_id":id,"action":"routine_save","id":routine,"name":"Resumo editado","prompt":"Revise git e entregue cinco linhas.","minute_of_day":570})).unwrap();
        assert_eq!(edited["routines"].as_array().unwrap().len(), 1);
        assert_eq!(edited["routines"][0]["name"], "Resumo editado");
        assert!(hub.bot_work_action(&daemon,json!({"thread_id":other,"action":"routine_save","id":routine,"name":"x","prompt":"x","minute_of_day":0})).is_err());
        let installed = dir.path().join("repo/.agents/skills/local");
        fs::create_dir_all(&installed).unwrap();
        fs::write(
            installed.join("SKILL.md"),
            "---\nname: local\ndescription: Skill de teste\n---\nLeia o git.",
        )
        .unwrap();
        let imported = hub
            .bot_work_action(
                &daemon,
                json!({"thread_id":id,"action":"skill_import","id":"local"}),
            )
            .unwrap();
        assert!(
            imported["skills"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["name"] == "local"
                    && s["instructions"].as_str().unwrap().contains("SKILL.md"))
        );
        // Suspensão/desligamento: registra uma perda e avança, sem iniciar agente.
        daemon
            .db()
            .execute(
                "UPDATE bot_routines SET next_at = ?2 WHERE id = ?1",
                params![
                    routine,
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_secs() as i64
                        - 3600
                ],
            )
            .unwrap();
        hub.tick_bot_routines(&daemon).unwrap();
        hub.tick_bot_routines(&daemon).unwrap();
        let work = hub.bot_work(&daemon, id).unwrap();
        assert_eq!(work["runs"].as_array().unwrap().len(), 1);
        assert_eq!(work["runs"][0]["status"], "missed");
        // Pausar impede o agendamento, mas o teste manual continua disponível.
        hub.bot_work_action(
            &daemon,
            json!({"thread_id":id,"action":"routine_toggle","id":routine}),
        )
        .unwrap();
        let work = hub
            .bot_work_action(&daemon, json!({"thread_id":id,"action":"run","id":routine}))
            .unwrap();
        assert_eq!(work["runs"][0]["turn_number"], 1);
        assert_eq!(work["runs"][0]["status"], "running");
        let prompt: String = daemon
            .db()
            .query_row(
                "SELECT user_prompt FROM agent_turns WHERE thread_id = ?1",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(prompt.contains("Revise git"));
        // Nenhuma rotina é enfileirada quando há um turno ativo.
        assert!(
            hub.bot_work_action(&daemon, json!({"thread_id":id,"action":"run","id":routine}))
                .is_err()
        );
        assert!(
            hub.bot_work_action(
                &daemon,
                json!({"thread_id":other,"action":"run","id":routine})
            )
            .is_err()
        );
        daemon
            .db()
            .execute(
                "UPDATE bot_routines SET enabled = 1, next_at = ?2 WHERE id = ?1",
                params![
                    routine,
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_secs() as i64
                        - 1
                ],
            )
            .unwrap();
        hub.tick_bot_routines(&daemon).unwrap();
        let work = hub.bot_work(&daemon, id).unwrap();
        assert_eq!(
            work["runs"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r["status"] == "missed")
                .count(),
            2
        );
        let (tx, _rx) = mpsc::channel(8);
        let mut client = Client {
            out: tx,
            attached: HashMap::new(),
            browser_input: None,
            role: ClientRole::Mcp,
            peer: None,
        };
        assert!(daemon.call("acp.bot_work_action",json!({"thread_id":id,"action":"routine_save","name":"Indevida","prompt":"x","minute_of_day":0}),&mut client).await.is_err());
        for role in [ClientRole::Unknown, ClientRole::Mcp] {
            client.role = role;
            assert!(daemon.call("acp.bot_work_action", json!({"thread_id":id,"action":"delegate","target_thread_id":other,"task":"x"}), &mut client).await.is_err());
        }
        let repasses: u32 = daemon
            .db()
            .query_row("SELECT COUNT(*) FROM bot_delegations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(repasses, 0);
    }

    #[tokio::test]
    async fn due_bot_routine_starts_once_and_recovery_preserves_completed_runs() {
        let dir = tempfile::tempdir().unwrap();
        let (daemon, ws) = test_daemon(dir.path());
        daemon.config.write().unwrap().acp.providers.insert(
            "bot-test".into(),
            crate::config::Provider {
                command: vec!["/bin/true".into()],
            },
        );
        let hub = &daemon.agents;
        let parent = hub
            .call(
                &daemon,
                "acp.thread_create",
                json!({"workspace_id":ws,"provider_id":"bot-test"}),
            )
            .unwrap();
        let parent = parent["id"].as_str().unwrap();
        hub.register_global_assistant(&daemon, parent).unwrap();
        let bot = hub
            .create_bot(
                &daemon,
                json!({"parent_thread_id":parent,"name":"Rotina","instructions":"Leia git."}),
            )
            .unwrap();
        let id = bot["id"].as_str().unwrap();
        let work = hub.bot_work_action(&daemon,json!({"thread_id":id,"action":"routine_save","name":"Diária","prompt":"Leia git.","minute_of_day":0})).unwrap();
        let routine = work["routines"][0]["id"].as_str().unwrap();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        daemon
            .db()
            .execute(
                "UPDATE bot_routines SET next_at = ?2 WHERE id = ?1",
                params![routine, stamp - 1],
            )
            .unwrap();
        hub.tick_bot_routines(&daemon).unwrap();
        hub.tick_bot_routines(&daemon).unwrap();
        let work = hub.bot_work(&daemon, id).unwrap();
        assert_eq!(work["runs"].as_array().unwrap().len(), 1);
        assert_eq!(work["runs"][0]["turn_number"], 1);
        assert_eq!(work["runs"][0]["status"], "running");
        // Simula queda antes da reconciliação de um turno já concluído.
        daemon.db().execute("UPDATE agent_turns SET status='completed', assistant_text='Relatório pronto.' WHERE thread_id=?1",[id]).unwrap();
        let reopened = db::open(&dir.path().join("flux.db")).unwrap();
        let status: String = reopened
            .query_row(
                "SELECT status FROM bot_runs WHERE thread_id=?1",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(status, "completed");
        let work = hub.bot_work(&daemon, id).unwrap();
        assert_eq!(work["runs"][0]["output"], "Relatório pronto.");
        assert_eq!(work["routines"][0]["enabled"], true);
        // "Executar agora" no mesmo segundo do horário já ocupa aquela execução.
        daemon
            .db()
            .execute(
                "UPDATE bot_routines SET next_at = (SELECT scheduled_at FROM bot_runs WHERE routine_id = ?1) WHERE id = ?1",
                params![routine],
            )
            .unwrap();
        hub.tick_bot_routines(&daemon).unwrap();
        let work = hub.bot_work(&daemon, id).unwrap();
        assert_eq!(work["runs"].as_array().unwrap().len(), 1);
        assert!(work["routines"][0]["next_at"].as_i64().unwrap() > stamp);
    }

    #[tokio::test]
    async fn interface_creates_a_bot_and_keeps_its_role() {
        let dir = tempfile::tempdir().unwrap();
        let (daemon, ws_id) = test_daemon(dir.path());
        daemon.config.write().unwrap().acp.providers.insert(
            "bot-test".into(),
            crate::config::Provider {
                command: vec!["/bin/true".into()],
            },
        );
        let parent = daemon
            .agents
            .call(
                &daemon,
                "acp.thread_create",
                json!({"workspace_id": ws_id, "provider_id": "bot-test"}),
            )
            .unwrap();
        let (tx, _rx) = mpsc::channel(8);
        let mut ui = Client {
            out: tx,
            attached: HashMap::new(),
            browser_input: None,
            role: ClientRole::Ui,
            peer: None,
        };
        // Conversa ainda sem nenhuma mensagem: o daemon não a registrou como Flux Bot.
        let (bot, _) = daemon
            .call(
                "acp.bot_create",
                json!({"parent_thread_id": parent["id"], "name": "Ana", "instructions": "Ajude."}),
                &mut ui,
            )
            .await
            .unwrap();
        assert_eq!(bot["title"], "Ana");
        assert!(ui.role == ClientRole::Ui);
    }

    #[tokio::test]
    async fn file_write_requires_authenticated_ui_role() {
        let dir = tempfile::tempdir().unwrap();
        let (daemon, ws_id) = test_daemon(dir.path());
        let read = daemon
            .workspace_call(
                "workspace.file_read",
                json!({"workspace_id": ws_id, "path": "shared.txt"}),
            )
            .unwrap();
        let v0 = read["version"].as_str().unwrap().to_owned();
        let (tx, _rx) = mpsc::channel(8);

        for role in [ClientRole::Unknown, ClientRole::Mcp] {
            let mut client = Client {
                out: tx.clone(),
                attached: HashMap::new(),
                browser_input: None,
                role,
                peer: None,
            };
            let err = daemon
                .call(
                    "workspace.file_write",
                    json!({
                        "workspace_id": ws_id,
                        "path": "shared.txt",
                        "content": "hacked\n",
                        "expected_version": v0,
                    }),
                    &mut client,
                )
                .await
                .err()
                .expect("esperava rejeição para cliente não autenticado");
            assert!(
                err.to_string().contains("interface autenticada"),
                "role={role:?} err={err}"
            );
        }
        assert_eq!(
            fs::read_to_string(dir.path().join("repo/shared.txt")).unwrap(),
            "v0\n"
        );

        let mut ui = Client {
            out: tx,
            attached: HashMap::new(),
            browser_input: None,
            role: ClientRole::Ui,
            peer: None,
        };
        let (res, _) = daemon
            .call(
                "workspace.file_write",
                json!({
                    "workspace_id": ws_id,
                    "path": "shared.txt",
                    "content": "ui-edit\n",
                    "expected_version": v0,
                }),
                &mut ui,
            )
            .await
            .unwrap();
        assert_eq!(res["status"], "saved");
        assert_eq!(
            fs::read_to_string(dir.path().join("repo/shared.txt")).unwrap(),
            "ui-edit\n"
        );
    }

    #[test]
    fn daemon_serializes_concurrent_file_writes_without_holding_db_lock() {
        let dir = tempfile::tempdir().unwrap();
        let (daemon, ws_id) = test_daemon(dir.path());
        let read = daemon
            .workspace_call(
                "workspace.file_read",
                json!({"workspace_id": ws_id, "path": "shared.txt"}),
            )
            .unwrap();
        let v0 = read["version"].as_str().unwrap().to_owned();

        // Verifica que segurar `file_write_lock` não bloqueia acesso ao SQLite.
        {
            let _wl = daemon.file_write_lock.lock().unwrap();
            assert!(daemon.db.try_lock().is_ok());
        }

        let handles: Vec<_> = (0..6)
            .map(|i| {
                let daemon = Arc::clone(&daemon);
                let ws_id = ws_id.clone();
                let v0 = v0.clone();
                std::thread::spawn(move || {
                    daemon
                        .workspace_call(
                            "workspace.file_write",
                            json!({
                                "workspace_id": ws_id,
                                "path": "shared.txt",
                                "content": format!("writer-{i}\n"),
                                "expected_version": v0,
                            }),
                        )
                        .unwrap()
                })
            })
            .collect();

        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let saved = results.iter().filter(|r| r["status"] == "saved").count();
        let conflicts = results.iter().filter(|r| r["status"] == "conflict").count();
        assert_eq!(
            saved, 1,
            "esperava exatamente 1 escrita vencedora, obteve {saved}"
        );
        assert_eq!(conflicts, 5, "esperava 5 conflitos, obteve {conflicts}");
    }

    #[test]
    fn file_write_rollback_and_list_do_not_deadlock() {
        let dir = tempfile::tempdir().unwrap();
        let (daemon, ws_id) = test_daemon(dir.path());
        let repo_dir = dir.path().join("repo");
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo_dir)
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["add", "-A"]);
        git(&["commit", "-qm", "init"]);

        daemon
            .workspace_call(
                "workspace.checkpoint",
                json!({"workspace_id": ws_id, "thread_id": "t1"}),
            )
            .unwrap();

        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut handles = Vec::new();

        for i in 0..3 {
            let daemon = Arc::clone(&daemon);
            let ws_id = ws_id.clone();
            handles.push(std::thread::spawn(move || {
                for step in 0..10 {
                    let read = daemon
                        .workspace_call(
                            "workspace.file_read",
                            json!({"workspace_id": ws_id, "path": "shared.txt"}),
                        )
                        .unwrap();
                    if let Some(ver) = read["version"].as_str() {
                        let _ = daemon.workspace_call(
                            "workspace.file_write",
                            json!({
                                "workspace_id": ws_id,
                                "path": "shared.txt",
                                "content": format!("w{i}-s{step}\n"),
                                "expected_version": ver,
                            }),
                        );
                    }
                }
            }));
        }

        {
            let daemon = Arc::clone(&daemon);
            let ws_id = ws_id.clone();
            handles.push(std::thread::spawn(move || {
                for _ in 0..6 {
                    let _ = daemon.workspace_call(
                        "workspace.rollback",
                        json!({"workspace_id": ws_id, "thread_id": "t1", "turn": 1}),
                    );
                }
            }));
        }

        {
            let daemon = Arc::clone(&daemon);
            let done = Arc::clone(&done);
            handles.push(std::thread::spawn(move || {
                while !done.load(Ordering::Relaxed) {
                    let _ = daemon.workspace_call("workspace.list", json!({})).unwrap();
                    std::thread::yield_now();
                }
            }));
        }

        for h in handles.drain(..4) {
            h.join().unwrap();
        }
        done.store(true, Ordering::Relaxed);
        for h in handles {
            h.join().unwrap();
        }
        // Arquivo permanece válido e legível após corrida controlada.
        let final_read = daemon
            .workspace_call(
                "workspace.file_read",
                json!({"workspace_id": ws_id, "path": "shared.txt"}),
            )
            .unwrap();
        assert!(final_read["content"].as_str().unwrap().contains('\n'));
    }

    #[tokio::test]
    async fn daemon_new_does_not_cleanup_credentials_before_acquiring_lock() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("runtime");
        let cred_dir = runtime.join("creds").join("active-req");
        fs::create_dir_all(&cred_dir).unwrap();
        let sentinel = cred_dir.join("secret.tmp");
        fs::write(&sentinel, "ativo").unwrap();

        // Mantém `flux-daemon.lock` retido por um daemon ativo simulado.
        let lock_file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(runtime.join("flux-daemon.lock"))
            .unwrap();
        lock_file.try_lock().unwrap();

        let conn = db::open(&dir.path().join("flux.db")).unwrap();
        let paths = Paths {
            config: dir.path().join("config"),
            scrollback: dir.path().join("scrollback"),
            runtime,
            worktrees: dir.path().join("worktrees"),
        };
        let daemon = Daemon::new(paths, Config::default(), conn);
        assert!(
            sentinel.exists(),
            "Daemon::new não pode limpar runtime/creds antes de adquirir flux-daemon.lock"
        );
        // `serve_with_ui` deve falhar no lock e preservar `runtime/creds` intacto.
        assert!(daemon.serve_with_ui(None).await.is_err());
        assert!(
            sentinel.exists(),
            "serve_with_ui não pode limpar runtime/creds sem adquirir o lock"
        );
    }

    #[tokio::test]
    async fn memory_mutations_require_authenticated_ui_role() {
        let dir = tempfile::tempdir().unwrap();
        let (daemon, _ws_id) = test_daemon(dir.path());
        let proj_id = daemon.workspace_call("project.list", json!({})).unwrap()[0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let (tx, _rx) = mpsc::channel(8);

        for role in [ClientRole::Unknown, ClientRole::Mcp] {
            let mut client = Client {
                out: tx.clone(),
                attached: HashMap::new(),
                browser_input: None,
                role,
                peer: None,
            };
            assert!(
                daemon
                    .call(
                        "memory.create",
                        json!({"scope": "global", "content": "nota", "confirmed": true}),
                        &mut client,
                    )
                    .await
                    .is_err()
            );
            assert!(
                daemon
                    .call("memory.list", json!({}), &mut client)
                    .await
                    .is_err(),
                "memory.list deve exigir ClientRole::Ui para {role:?}"
            );
            assert!(
                daemon
                    .call(
                        "acp.prompt",
                        json!({"thread_id": "thr_x", "text": "oi", "include_memory": true}),
                        &mut client,
                    )
                    .await
                    .is_err(),
                "include_memory=true deve exigir ClientRole::Ui para {role:?}"
            );
        }

        let mut ui = Client {
            out: tx,
            attached: HashMap::new(),
            browser_input: None,
            role: ClientRole::Ui,
            peer: None,
        };
        let (created, _) = daemon
            .call(
                "memory.create",
                json!({
                    "scope": "project",
                    "project_id": proj_id,
                    "content": "Usar SQLite WAL",
                    "confirmed": true
                }),
                &mut ui,
            )
            .await
            .unwrap();
        let id = created["id"].as_str().unwrap().to_owned();

        // Bloqueia segredo mesmo vindo da UI.
        assert!(
            daemon
                .call(
                    "memory.update",
                    json!({
                        "id": id,
                        "content": "ghp_abcdefghijklmnopqrstuvwxyz123456",
                        "confirmed": true
                    }),
                    &mut ui,
                )
                .await
                .is_err()
        );

        let (updated, _) = daemon
            .call(
                "memory.update",
                json!({
                    "id": id,
                    "content": "Usar SQLite WAL + foreign_keys",
                    "confirmed": true
                }),
                &mut ui,
            )
            .await
            .unwrap();
        assert_eq!(updated["content"], "Usar SQLite WAL + foreign_keys");

        let (list, _) = daemon
            .call(
                "memory.list",
                json!({"scope": "project", "project_id": proj_id}),
                &mut ui,
            )
            .await
            .unwrap();
        assert_eq!(list.as_array().unwrap().len(), 1);

        daemon
            .call("memory.delete", json!({"id": id}), &mut ui)
            .await
            .unwrap();
        let (after, _) = daemon
            .call("memory.list", json!({}), &mut ui)
            .await
            .unwrap();
        assert!(after.as_array().unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn memory_event_is_only_sent_to_ui_role_and_explicit_scope_excludes_host_project() {
        let dir = tempfile::tempdir().unwrap();
        let (daemon, ws_id) = test_daemon(dir.path());
        let host_proj = daemon.workspace_call("project.list", json!({})).unwrap()[0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let other_dir = dir.path().join("other");
        fs::create_dir_all(&other_dir).unwrap();
        let other_proj = daemon
            .workspace_call("project.add", json!({"path": other_dir}))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();

        // Cria memórias global, do projeto hospedeiro e do outro projeto.
        let (tx_ui, _rx_ui) = mpsc::channel(8);
        let mut ui = Client {
            out: tx_ui,
            attached: HashMap::new(),
            browser_input: None,
            role: ClientRole::Ui,
            peer: None,
        };
        let mut mem_rx = daemon.memories.subscribe();
        daemon
            .call(
                "memory.create",
                json!({"scope": "global", "content": "Nota Global", "confirmed": true}),
                &mut ui,
            )
            .await
            .unwrap();
        assert_eq!(mem_rx.try_recv().unwrap()["method"], "memory.event");
        daemon
            .call(
                "memory.create",
                json!({"scope": "project", "project_id": host_proj, "content": "Segredo Host", "confirmed": true}),
                &mut ui,
            )
            .await
            .unwrap();
        daemon
            .call(
                "memory.create",
                json!({"scope": "project", "project_id": other_proj, "content": "Nota Outro", "confirmed": true}),
                &mut ui,
            )
            .await
            .unwrap();

        // Contexto explícito (assistente global): inclui apenas global + projetos mencionados via #.
        let ctx_only_global = memory::build_prompt_context(&daemon.db(), &[]).unwrap();
        assert!(ctx_only_global.contains("Nota Global"));
        assert!(!ctx_only_global.contains("Segredo Host"));
        assert!(!ctx_only_global.contains("Nota Outro"));

        let ctx_with_other = memory::build_prompt_context(&daemon.db(), &[other_proj]).unwrap();
        assert!(ctx_with_other.contains("Nota Global"));
        assert!(ctx_with_other.contains("Nota Outro"));
        assert!(!ctx_with_other.contains("Segredo Host"));

        // Sobe servidor real com --ui-fd (serve_with_ui) e confirma que cliente comum no socket não recebe memory.event.
        let (ui_server, ui_client) = std::os::unix::net::UnixStream::pair().unwrap();
        let serve_daemon = Arc::clone(&daemon);
        let serve_handle =
            tokio::spawn(async move { serve_daemon.serve_with_ui(Some(ui_server)).await });
        let sock = daemon.socket();
        let plain_stream = (0..100)
            .find_map(|_| {
                std::thread::sleep(Duration::from_millis(10));
                std::os::unix::net::UnixStream::connect(&sock).ok()
            })
            .expect("socket do daemon não abriu");
        plain_stream
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        ui_client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();

        let mut ui_c = ui_client;
        let mut plain_c = plain_stream;
        let create_req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "memory.create",
            "params": {"scope": "global", "content": "Evento UI", "confirmed": true}
        });
        flux_protocol::write_frame(&mut ui_c, create_req.to_string().as_bytes()).unwrap();
        let mut ui_saw_event = false;
        let mut ui_saw_reply = false;
        while !(ui_saw_event && ui_saw_reply) {
            let msg: Value =
                serde_json::from_slice(&flux_protocol::read_frame(&mut ui_c).unwrap()).unwrap();
            if msg["method"] == "memory.event" {
                ui_saw_event = true;
            }
            if msg["id"] == 1 {
                assert!(msg.get("error").is_none(), "{msg}");
                ui_saw_reply = true;
            }
        }
        assert!(ui_saw_event);

        // Cliente comum no socket não pode receber memory.event (nem responder com ele antes de ping/pong).
        let ping = json!({"jsonrpc": "2.0", "id": 9, "method": "daemon.status", "params": {}});
        flux_protocol::write_frame(&mut plain_c, ping.to_string().as_bytes()).unwrap();
        let mut plain_saw_event = false;
        loop {
            let msg: Value =
                serde_json::from_slice(&flux_protocol::read_frame(&mut plain_c).unwrap()).unwrap();
            if msg["method"] == "memory.event" {
                plain_saw_event = true;
            }
            if msg["id"] == 9 {
                break;
            }
        }
        assert!(
            !plain_saw_event,
            "cliente não autenticado não pode receber memory.event"
        );
        let _ = ws_id;
        daemon.shutdown.notify_one();
        let _ = serve_handle.await;
    }

    #[test]
    fn sensitive_outbound_detects_auth_tokens_and_skips_browser_frames() {
        let cred_resp = jsonrpc_ok(
            Value::Number(1.into()),
            Value::Array(vec![json!({"request": {}, "auth_token": "tok"})]),
        );
        assert!(is_sensitive_outbound(&cred_resp));
        let frame = json!({"jsonrpc": "2.0", "method": "browser.frame", "params": {"data": "abc"}});
        assert!(!is_sensitive_outbound(&frame));
        let ok = jsonrpc_ok(Value::Number(2.into()), json!({"status": "ok"}));
        assert!(!is_sensitive_outbound(&ok));
    }

    #[tokio::test]
    async fn drain_sensitive_channel_zeroes_queued_auth_tokens() {
        let (tx, mut rx) = mpsc::channel::<Value>(4);
        tx.try_send(jsonrpc_ok(
            Value::Number(1.into()),
            Value::Array(vec![
                json!({"request": {}, "auth_token": "SECRET_QUEUED_TOKEN"}),
            ]),
        ))
        .unwrap();
        // Reserva um permit antes de fechar: `drain_sensitive_channel` deve aguardar
        // o envio do permit antes de retornar, drenando e zerando a mensagem.
        let permit = tx.reserve_owned().await.unwrap();
        let mut drainer = tokio::spawn(async move {
            drain_sensitive_channel(&mut rx).await;
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut drainer)
                .await
                .is_err(),
            "drain_sensitive_channel não deve retornar enquanto houver permit reservado"
        );
        permit.send(jsonrpc_ok(
            Value::Number(2.into()),
            Value::Array(vec![
                json!({"request": {}, "auth_token": "SECRET_PERMIT_TOKEN"}),
            ]),
        ));
        tokio::time::timeout(Duration::from_secs(2), drainer)
            .await
            .expect("drain_sensitive_channel excedeu limite")
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn daemon_shutdown_marks_flag_before_reply_and_rejects_hello() {
        let dir = tempfile::tempdir().unwrap();
        let (daemon, _ws_id) = test_daemon(dir.path());
        let (ui_server, mut ui_client) = std::os::unix::net::UnixStream::pair().unwrap();
        ui_client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let daemon_srv = Arc::clone(&daemon);
        let srv = tokio::spawn(async move { daemon_srv.serve_with_ui(Some(ui_server)).await });
        let sock = daemon.socket();
        // Aguarda socket abrir.
        let mut probe = None;
        for _ in 0..100 {
            if let Ok(s) = std::os::unix::net::UnixStream::connect(&sock) {
                probe = Some(s);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let mut probe = probe.expect("socket do daemon não abriu");
        probe
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        // Hello funciona antes do shutdown.
        let hello = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "daemon.hello",
            "params": {"protocol_version": PROTOCOL_VERSION}
        });
        flux_protocol::write_frame(&mut probe, hello.to_string().as_bytes()).unwrap();
        let hello_ok: Value =
            serde_json::from_slice(&flux_protocol::read_frame(&mut probe).unwrap()).unwrap();
        assert!(hello_ok.get("error").is_none(), "{hello_ok}");

        // Envia shutdown e confirma que `shutting_down` já está `true` assim que responde.
        let sd = json!({"jsonrpc": "2.0", "id": 2, "method": "daemon.shutdown", "params": {}});
        flux_protocol::write_frame(&mut ui_client, sd.to_string().as_bytes()).unwrap();
        let sd_resp: Value =
            serde_json::from_slice(&flux_protocol::read_frame(&mut ui_client).unwrap()).unwrap();
        assert_eq!(sd_resp["id"], 2, "{sd_resp}");
        assert!(sd_resp.get("error").is_none(), "{sd_resp}");
        assert!(daemon.shutting_down.load(Ordering::SeqCst));

        // Mesmo numa conexão já aberta antes do shutdown, `daemon.hello` deve ser rejeitado
        // com erro explícito "daemon em encerramento" ou EOF limpo.
        let hello2 = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "daemon.hello",
            "params": {"protocol_version": PROTOCOL_VERSION}
        });
        flux_protocol::write_frame(&mut probe, hello2.to_string().as_bytes()).unwrap();
        match flux_protocol::read_frame(&mut probe) {
            Ok(frame) => {
                let resp: Value = serde_json::from_slice(&frame).unwrap();
                let msg = resp["error"]["message"].as_str().unwrap_or_default();
                assert!(msg.contains("daemon em encerramento"), "{resp}");
            }
            Err(err) => assert!(
                matches!(
                    err.kind(),
                    std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset
                ),
                "erro inesperado ao ler rejeição de hello: {err}"
            ),
        }
        drop(probe);
        drop(ui_client);
        tokio::time::timeout(Duration::from_secs(3), srv)
            .await
            .expect("daemon não encerrou no prazo")
            .expect("join do servidor falhou")
            .expect("serve_with_ui retornou erro");
    }

    fn make_gate_vault() -> (
        Arc<crate::vault::Vault>,
        tokio::sync::oneshot::Receiver<()>,
        std::sync::mpsc::Sender<()>,
    ) {
        use crate::vault::{Vault, VaultBackend, VaultBackendError};
        use flux_protocol::{VaultBackendState, VaultBackendStatus};
        use zeroize::Zeroizing;

        struct GateBackend {
            entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
            release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        }
        impl VaultBackend for GateBackend {
            fn name(&self) -> &'static str {
                "gate"
            }
            fn status(&self) -> VaultBackendStatus {
                if let Some(tx) = self
                    .entered
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                {
                    let _ = tx.send(());
                }
                if let Some(rx) = self
                    .release
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                {
                    let _ = rx.recv_timeout(Duration::from_secs(5));
                }
                VaultBackendStatus {
                    state: VaultBackendState::Available,
                    backend: "gate".into(),
                    reason: None,
                }
            }
            fn store_fields(
                &self,
                _id: &str,
                _name: &str,
                _fields: &HashMap<String, Zeroizing<String>>,
            ) -> Result<(), VaultBackendError> {
                Err(VaultBackendError::Unavailable("gate".into()))
            }
            fn load_fields(
                &self,
                _id: &str,
                _fields: &[String],
            ) -> Result<HashMap<String, Zeroizing<String>>, VaultBackendError> {
                Err(VaultBackendError::Unavailable("gate".into()))
            }
            fn delete_fields(&self, _id: &str) -> Result<(), VaultBackendError> {
                Ok(())
            }
        }

        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let backend = Arc::new(GateBackend {
            entered: Mutex::new(Some(entered_tx)),
            release: Mutex::new(Some(release_rx)),
        });
        (
            Arc::new(Vault::with_backend(backend)),
            entered_rx,
            release_tx,
        )
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn daemon_shutdown_completes_even_with_blocked_ui_vault_task() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join("d/flux.db")).unwrap();
        let paths = Paths {
            config: dir.path().join("c/config.toml"),
            scrollback: dir.path().join("s/scrollback"),
            runtime: dir.path().join("r/flux"),
            worktrees: dir.path().join("d/worktrees"),
        };
        fs::create_dir_all(&paths.runtime).unwrap();
        let (vault, entered_rx, release_tx) = make_gate_vault();
        let daemon = Daemon::new_with_vault(paths, Config::default(), db, vault);
        let (ui_server, mut ui_client) = std::os::unix::net::UnixStream::pair().unwrap();
        ui_client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let daemon_srv = Arc::clone(&daemon);
        let srv = tokio::spawn(async move { daemon_srv.serve_with_ui(Some(ui_server)).await });
        let sock = daemon.socket();
        for _ in 0..100 {
            if sock.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(sock.exists(), "socket não abriu");

        // Dispara task `vault.status` bloqueada que segura clone de `client.out`.
        let vreq = json!({"jsonrpc": "2.0", "id": 10, "method": "vault.status", "params": {}});
        flux_protocol::write_frame(&mut ui_client, vreq.to_string().as_bytes()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), entered_rx)
            .await
            .expect("vault.status não bloqueou a tempo")
            .unwrap();

        // Enquanto a task `vault.status` segue bloqueada, `daemon.shutdown` DEVE responder `{}`.
        let sd = json!({"jsonrpc": "2.0", "id": 11, "method": "daemon.shutdown", "params": {}});
        flux_protocol::write_frame(&mut ui_client, sd.to_string().as_bytes()).unwrap();
        let sd_resp: Value =
            serde_json::from_slice(&flux_protocol::read_frame(&mut ui_client).unwrap()).unwrap();
        assert_eq!(sd_resp["id"], 11, "{sd_resp}");
        assert!(sd_resp.get("error").is_none(), "{sd_resp}");
        assert!(daemon.shutting_down.load(Ordering::SeqCst));

        // Conexão concorrente durante shutdown: exige EOF, ConnectionRefused ou "daemon em encerramento".
        match std::os::unix::net::UnixStream::connect(&sock) {
            Ok(mut late) => {
                late.set_read_timeout(Some(Duration::from_millis(500)))
                    .unwrap();
                let hello = json!({
                    "jsonrpc": "2.0",
                    "id": 12,
                    "method": "daemon.hello",
                    "params": {"protocol_version": PROTOCOL_VERSION}
                });
                if flux_protocol::write_frame(&mut late, hello.to_string().as_bytes()).is_ok() {
                    match flux_protocol::read_frame(&mut late) {
                        Ok(frame) => {
                            let resp: Value = serde_json::from_slice(&frame).unwrap();
                            let msg = resp["error"]["message"].as_str().unwrap_or_default();
                            assert!(msg.contains("daemon em encerramento"), "{resp}");
                        }
                        Err(err) => assert!(
                            matches!(
                                err.kind(),
                                std::io::ErrorKind::UnexpectedEof
                                    | std::io::ErrorKind::ConnectionReset
                            ),
                            "erro inesperado em late hello: {err}"
                        ),
                    }
                }
            }
            Err(err) => assert!(
                matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                ),
                "erro inesperado ao conectar durante shutdown: {err}"
            ),
        }

        // Libera task `vault.status` e exige que `serve_with_ui` conclua com `Ok(())`.
        let _ = release_tx.send(());
        tokio::time::timeout(Duration::from_secs(3), srv)
            .await
            .expect("serve_with_ui excedeu timeout")
            .expect("join do servidor falhou")
            .expect("serve_with_ui retornou erro");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ui_disconnect_with_blocked_vault_task_updates_active_and_cancels() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join("d/flux.db")).unwrap();
        let paths = Paths {
            config: dir.path().join("c/config.toml"),
            scrollback: dir.path().join("s/scrollback"),
            runtime: dir.path().join("r/flux"),
            worktrees: dir.path().join("d/worktrees"),
        };
        fs::create_dir_all(&paths.runtime).unwrap();
        let (vault, entered_rx, release_tx) = make_gate_vault();
        let daemon = Daemon::new_with_vault(paths, Config::default(), db, vault);
        let (ui_server, mut ui_client) = std::os::unix::net::UnixStream::pair().unwrap();
        let daemon_srv = Arc::clone(&daemon);
        let srv = tokio::spawn(async move { daemon_srv.serve_with_ui(Some(ui_server)).await });
        let sock = daemon.socket();
        for _ in 0..100 {
            if sock.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(sock.exists(), "socket não abriu");
        assert!(daemon.ui_channel_active.load(Ordering::SeqCst));

        // Task `vault.status` bloqueada segurando clone de `client.out`.
        let vreq = json!({"jsonrpc": "2.0", "id": 20, "method": "vault.status", "params": {}});
        flux_protocol::write_frame(&mut ui_client, vreq.to_string().as_bytes()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), entered_rx)
            .await
            .expect("vault.status não bloqueou a tempo")
            .unwrap();

        // Desconecta UI SEM enviar `daemon.shutdown`: `ui_channel_active` deve cair mesmo com task bloqueada.
        drop(ui_client);
        tokio::time::timeout(Duration::from_secs(2), async {
            while daemon.ui_channel_active.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("ui_channel_active ficou preso em true após disconnect da UI");

        let _ = release_tx.send(());
        daemon.shutdown.notify_one();
        tokio::time::timeout(Duration::from_secs(3), srv)
            .await
            .expect("serve_with_ui excedeu timeout")
            .expect("join do servidor falhou")
            .expect("serve_with_ui retornou erro");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn writer_half_close_flushes_queued_responses_and_rejects_new_sends() {
        let (srv_std, mut cli_std) = std::os::unix::net::UnixStream::pair().unwrap();
        srv_std.set_nonblocking(true).unwrap();
        cli_std
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let (_read, write) = UnixStream::from_std(srv_std).unwrap().into_split();
        let (out, pending) = mpsc::channel::<Value>(4);
        let (flush_tx, flush_rx) = mpsc::channel::<(Value, tokio::sync::oneshot::Sender<()>)>(1);

        // Enfileira resposta e fecha `flush_tx` ANTES de iniciar o writer (ordenação determinística:
        // o primeiro poll `biased;` observa half-close, fecha `pending` e ainda envia `id: 7`).
        out.try_send(jsonrpc_ok(Value::Number(7.into()), json!({"ok": true})))
            .unwrap();
        drop(flush_tx);
        let writer = tokio::spawn(run_writer_loop(write, pending, flush_rx));

        // Aguarda fechamento determinístico de `pending` antes de checar rejeição de novos envios.
        tokio::time::timeout(Duration::from_secs(2), out.closed())
            .await
            .expect("pending não fechou após half-close");
        assert!(out.is_closed(), "pending deve fechar após half-close");
        assert!(
            out.try_send(jsonrpc_ok(Value::Number(8.into()), json!({})))
                .is_err()
        );
        // A resposta já enfileirada DEVE chegar ao cliente.
        let frame = flux_protocol::read_frame(&mut cli_std).unwrap();
        let resp: Value = serde_json::from_slice(&frame).unwrap();
        assert_eq!(resp["id"], 7, "{resp}");
        assert_eq!(resp["result"]["ok"], true);
        drop(out);
        tokio::time::timeout(Duration::from_secs(2), writer)
            .await
            .expect("writer não encerrou após esvaziar fila no half-close")
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn writer_flush_drains_reserved_permit_before_done() {
        let (srv_std, mut cli_std) = std::os::unix::net::UnixStream::pair().unwrap();
        srv_std.set_nonblocking(true).unwrap();
        cli_std
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let (_read, write) = UnixStream::from_std(srv_std).unwrap().into_split();
        let (out, pending) = mpsc::channel::<Value>(2);
        let (flush_tx, flush_rx) = mpsc::channel::<(Value, tokio::sync::oneshot::Sender<()>)>(1);

        let permit = out.clone().reserve_owned().await.unwrap();
        let (done_tx, mut done_rx) = tokio::sync::oneshot::channel();
        // Envia flush ANTES de iniciar o writer (ordenação determinística).
        flush_tx
            .send((jsonrpc_ok(Value::Number(99.into()), json!({})), done_tx))
            .await
            .unwrap();
        let writer = tokio::spawn(run_writer_loop(write, pending, flush_rx));
        tokio::time::timeout(Duration::from_secs(2), out.closed())
            .await
            .expect("pending não fechou antes de drenar permit");
        // Enquanto o permit reservado ainda não foi enviado/dropado, `done` não deve resolver.
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut done_rx)
                .await
                .is_err(),
            "done resolveu antes de drenar permit reservado"
        );
        assert!(
            out.is_closed(),
            "pending deve fechar antes de concluir flush"
        );
        permit.send(jsonrpc_ok(
            Value::Number(1.into()),
            Value::Array(vec![
                json!({"request": {}, "auth_token": "SECRET_PERMIT_FLUSH"}),
            ]),
        ));
        tokio::time::timeout(Duration::from_secs(2), done_rx)
            .await
            .expect("done não resolveu após enviar permit")
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), writer)
            .await
            .expect("writer não encerrou após done")
            .unwrap();

        let frame = flux_protocol::read_frame(&mut cli_std).unwrap();
        let resp: Value = serde_json::from_slice(&frame).unwrap();
        assert_eq!(resp["id"], 99, "{resp}");
        // Nenhum frame sensível do permit drenado deve ter sido enviado ao socket.
        assert_eq!(
            flux_protocol::read_frame(&mut cli_std).unwrap_err().kind(),
            std::io::ErrorKind::UnexpectedEof
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn writer_flush_drains_full_queue_before_done() {
        let (srv_std, cli_std) = std::os::unix::net::UnixStream::pair().unwrap();
        srv_std.set_nonblocking(true).unwrap();
        cli_std
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let (_read, write) = UnixStream::from_std(srv_std).unwrap().into_split();
        let (out, pending) = mpsc::channel::<Value>(2);
        let (flush_tx, flush_rx) = mpsc::channel::<(Value, tokio::sync::oneshot::Sender<()>)>(1);

        // Preenche completamente a fila `pending` com mensagens contendo `auth_token`.
        out.try_send(jsonrpc_ok(
            Value::Number(1.into()),
            Value::Array(vec![json!({"request": {}, "auth_token": "SECRET_FULL_1"})]),
        ))
        .unwrap();
        out.try_send(jsonrpc_ok(
            Value::Number(2.into()),
            Value::Array(vec![json!({"request": {}, "auth_token": "SECRET_FULL_2"})]),
        ))
        .unwrap();
        assert_eq!(out.capacity(), 0);
        assert!(matches!(
            out.try_send(jsonrpc_ok(Value::Number(3.into()), json!({}))),
            Err(mpsc::error::TrySendError::Full(_))
        ));

        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        // Envia flush ANTES de iniciar o writer: `biased;` garante que `id: 99` é processado primeiro
        // e `SECRET_FULL_1`/`SECRET_FULL_2` são drenados sem serem escritos no socket.
        flush_tx
            .send((jsonrpc_ok(Value::Number(99.into()), json!({})), done_tx))
            .await
            .unwrap();
        let writer = tokio::spawn(run_writer_loop(write, pending, flush_rx));
        tokio::time::timeout(Duration::from_secs(2), done_rx)
            .await
            .expect("flush não completou")
            .unwrap();
        // Ao receber `done`, a fila já deve estar fechada e drenada.
        assert!(out.is_closed(), "pending deve estar fechado antes de done");
        tokio::time::timeout(Duration::from_secs(2), writer)
            .await
            .expect("writer não encerrou após done")
            .unwrap();

        let mut cli = cli_std;
        let frame = flux_protocol::read_frame(&mut cli).unwrap();
        let resp: Value = serde_json::from_slice(&frame).unwrap();
        assert_eq!(resp["id"], 99, "{resp}");
        assert_eq!(
            flux_protocol::read_frame(&mut cli).unwrap_err().kind(),
            std::io::ErrorKind::UnexpectedEof
        );
    }

    #[tokio::test]
    async fn write_outbound_raii_zeroes_payload_and_message_on_blocked_socket_timeout() {
        let (srv_std, _cli_std) = std::os::unix::net::UnixStream::pair().unwrap();
        srv_std.set_nonblocking(true).unwrap();
        let (_read, mut write) = UnixStream::from_std(srv_std).unwrap().into_split();

        let dropped_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let big_secret = "S".repeat(16 * 1024 * 1024);
        let mut msg = jsonrpc_ok(
            Value::Number(1.into()),
            Value::Array(vec![json!({"request": {}, "auth_token": big_secret})]),
        );
        // Chama diretamente a função real `write_outbound_with_timeout` (sem duplicar corpo).
        let ok = write_outbound_with_timeout(
            &mut write,
            &mut msg,
            Duration::from_millis(40),
            Some(Arc::clone(&dropped_flag)),
        )
        .await;
        assert!(!ok, "esperava timeout/falha no buffer cheio do socket");
        assert!(
            dropped_flag.load(Ordering::SeqCst),
            "ZeroizePayload não foi dropado/zerado no timeout"
        );
        assert_eq!(
            msg["result"][0]["auth_token"].as_str(),
            Some(""),
            "ZeroizeOutboundGuard não zerou message no timeout"
        );
    }

    #[tokio::test]
    async fn send_response_zeroes_sensitive_payload_on_closed_channel() {
        let mut msg = jsonrpc_ok(
            Value::Number(1.into()),
            Value::Array(vec![
                json!({"request": {}, "auth_token": "SECRET_DROPPED_TOK"}),
            ]),
        );
        zeroize_if_sensitive(&mut msg);
        assert_eq!(msg["result"][0]["auth_token"].as_str(), Some(""));

        let mut frame =
            json!({"jsonrpc": "2.0", "method": "browser.frame", "params": {"data": "img"}});
        zeroize_if_sensitive(&mut frame);
        assert_eq!(frame["params"]["data"].as_str(), Some("img"));

        let (tx, rx) = mpsc::channel::<Value>(1);
        drop(rx);
        let resp = jsonrpc_ok(
            Value::Number(2.into()),
            Value::Array(vec![
                json!({"request": {}, "auth_token": "SECRET_CLOSED_CHAN"}),
            ]),
        );
        assert!(!send_response(&tx, resp).await);
    }
}
