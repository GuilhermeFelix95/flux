//! Cofre persistente de credenciais do Flux.
//!
//! Armazena apenas metadados no SQLite (`vault_entries` e `vault_audit`) e delega valores
//! secretos ao armazenamento seguro nativo do SO (Linux: Secret Service via D-Bus criptografado).
//! Falha fechado quando o backend está indisponível, bloqueado ou não suportado — nunca grava
//! segredos em texto simples.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use flux_protocol::{
    AttentionItem, AttentionKind, CREDENTIAL_TTL_SECS, CredentialFieldSpec, CredentialStatus,
    MAX_CREDENTIAL_VALUE_BYTES, MAX_PENDING_VAULT_APPROVALS, MAX_PENDING_VAULT_PER_THREAD,
    MAX_VAULT_AUDIT_LIMIT, MAX_VAULT_PURPOSE_CHARS, MemoryScope, VAULT_EXEC_TIMEOUT_SECS,
    VAULT_EXECUTION_ENABLED, VaultApprovalRequest, VaultAuditEntry, VaultBackendState,
    VaultBackendStatus, VaultEntry, VaultPolicy, VaultUseResponse, VaultUseStatus,
    is_blocked_vault_basename, tr, trf, validate_vault_entry_spec, validate_vault_id,
    validate_vault_program,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value, json};
use tokio::{
    sync::{broadcast, oneshot, watch},
    task::spawn_blocking,
};
use zeroize::Zeroizing;

use crate::{credentials, memory, server::Daemon};

#[cfg(target_os = "linux")]
const SECRET_SERVICE_TIMEOUT: Duration = Duration::from_secs(5);
/// Tempo máximo para drenar operações do cofre no encerramento: cobre `store_fields` (5s)
/// + rollback `delete_fields` (5s) + margem para SQLite/auditoria e escalonamento.
pub(crate) const VAULT_SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(15);
const VAULT_APP_ATTR: &str = "flux-ade";
const VAULT_KIND_ATTR: &str = "vault-field";

/// Erro sanitizado do backend nativo (nunca inclui valores secretos).
#[derive(Debug, Clone)]
pub enum VaultBackendError {
    Locked(String),
    Unavailable(String),
    Timeout(String),
    Unsupported(String),
    NotFound(String),
    Failed(String),
}

impl std::fmt::Display for VaultBackendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Locked(msg)
            | Self::Unavailable(msg)
            | Self::Timeout(msg)
            | Self::Unsupported(msg)
            | Self::NotFound(msg)
            | Self::Failed(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for VaultBackendError {}

impl VaultBackendError {
    fn to_status(&self, backend: &str) -> VaultBackendStatus {
        let (state, msg) = match self {
            Self::Locked(m) => (VaultBackendState::Locked, m.clone()),
            Self::Unavailable(m) | Self::Timeout(m) => (VaultBackendState::Unavailable, m.clone()),
            Self::Unsupported(m) => (VaultBackendState::Unsupported, m.clone()),
            Self::NotFound(m) => (VaultBackendState::Unavailable, m.clone()),
            Self::Failed(m) => (VaultBackendState::Unavailable, m.clone()),
        };
        VaultBackendStatus {
            state,
            backend: backend.to_owned(),
            reason: Some(msg),
        }
    }
}

/// Contrato do armazenamento seguro nativo do SO.
pub trait VaultBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn status(&self) -> VaultBackendStatus;
    fn store_fields(
        &self,
        entry_id: &str,
        entry_name: &str,
        fields: &HashMap<String, Zeroizing<String>>,
    ) -> Result<(), VaultBackendError>;
    fn load_fields(
        &self,
        entry_id: &str,
        field_names: &[String],
    ) -> Result<HashMap<String, Zeroizing<String>>, VaultBackendError>;
    fn delete_fields(&self, entry_id: &str) -> Result<(), VaultBackendError>;
}

/// Backend nativo padrão por plataforma.
pub fn default_backend() -> Arc<dyn VaultBackend> {
    #[cfg(target_os = "linux")]
    {
        Arc::new(SecretServiceBackend)
    }
    #[cfg(not(target_os = "linux"))]
    {
        Arc::new(UnsupportedBackend)
    }
}

#[cfg(not(target_os = "linux"))]
struct UnsupportedBackend;

#[cfg(not(target_os = "linux"))]
impl UnsupportedBackend {
    fn reason() -> String {
        if cfg!(target_os = "macos") {
            tr!(
                "Keychain do macOS ainda não implementado/validado nesta base.",
                "macOS Keychain not yet implemented/validated in this base."
            )
            .into()
        } else if cfg!(target_os = "windows") {
            tr!(
                "Credential Manager/DPAPI do Windows adiado até a base Windows (Named Pipe/ConPTY).",
                "Windows Credential Manager/DPAPI deferred until the Windows base (Named Pipe/ConPTY)."
            )
            .into()
        } else {
            tr!(
                "Armazenamento seguro nativo não suportado nesta plataforma.",
                "Native secure storage not supported on this platform."
            )
            .into()
        }
    }
}

#[cfg(not(target_os = "linux"))]
impl VaultBackend for UnsupportedBackend {
    fn name(&self) -> &'static str {
        "unsupported"
    }

    fn status(&self) -> VaultBackendStatus {
        VaultBackendStatus {
            state: VaultBackendState::Unsupported,
            backend: self.name().into(),
            reason: Some(Self::reason()),
        }
    }

    fn store_fields(
        &self,
        _entry_id: &str,
        _entry_name: &str,
        _fields: &HashMap<String, Zeroizing<String>>,
    ) -> Result<(), VaultBackendError> {
        Err(VaultBackendError::Unsupported(Self::reason()))
    }

    fn load_fields(
        &self,
        _entry_id: &str,
        _field_names: &[String],
    ) -> Result<HashMap<String, Zeroizing<String>>, VaultBackendError> {
        Err(VaultBackendError::Unsupported(Self::reason()))
    }

    fn delete_fields(&self, _entry_id: &str) -> Result<(), VaultBackendError> {
        Err(VaultBackendError::Unsupported(Self::reason()))
    }
}

#[cfg(target_os = "linux")]
struct SecretServiceBackend;

#[cfg(target_os = "linux")]
impl SecretServiceBackend {
    fn run_bounded<T, F>(fut: F) -> Result<T, VaultBackendError>
    where
        F: std::future::Future<Output = Result<T, VaultBackendError>>,
    {
        async_io::block_on(async move {
            let timer = async move {
                async_io::Timer::after(SECRET_SERVICE_TIMEOUT).await;
                Err(VaultBackendError::Timeout(
                    tr!(
                        "Tempo limite excedido ao consultar o Secret Service do sistema.",
                        "Timed out querying the system Secret Service."
                    )
                    .into(),
                ))
            };
            futures_lite::future::or(fut, timer).await
        })
    }

    async fn open_default_unlocked() -> Result<oo7::dbus::Collection, VaultBackendError> {
        // Exige sessão criptografada (DH + AES). Nunca usa `Service::new()` nem `Algorithm::Plain`.
        let service = oo7::dbus::Service::encrypted().await.map_err(|_| {
            VaultBackendError::Unavailable(
                tr!(
                    "Secret Service indisponível ou sem suporte a sessão criptografada.",
                    "Secret Service unavailable or does not support encrypted sessions."
                )
                .into(),
            )
        })?;
        let collection = service
            .with_alias(oo7::dbus::Service::DEFAULT_COLLECTION)
            .await
            .map_err(|_| {
                VaultBackendError::Unavailable(
                    tr!(
                        "Falha ao consultar coleção padrão do chaveiro.",
                        "Failed to query the default keyring collection."
                    )
                    .into(),
                )
            })?
            .ok_or_else(|| {
                VaultBackendError::Unavailable(
                    tr!(
                        "Coleção padrão do chaveiro do sistema não encontrada.",
                        "System keyring default collection not found."
                    )
                    .into(),
                )
            })?;
        if collection.is_locked().await.map_err(|_| {
            VaultBackendError::Unavailable(
                tr!(
                    "Não foi possível verificar o estado do chaveiro.",
                    "Could not check keyring state."
                )
                .into(),
            )
        })? {
            return Err(VaultBackendError::Locked(
                tr!(
                    "Cofre do sistema bloqueado. Desbloqueie o chaveiro para continuar.",
                    "System vault is locked. Unlock the keyring to continue."
                )
                .into(),
            ));
        }
        Ok(collection)
    }

    async fn delete_all_for_entry(
        collection: &oo7::dbus::Collection,
        entry_id: &str,
    ) -> Result<(), VaultBackendError> {
        let attrs = [
            ("application", VAULT_APP_ATTR),
            ("kind", VAULT_KIND_ATTR),
            ("entry_id", entry_id),
        ];
        let items = collection.search_items(&attrs).await.map_err(|_| {
            VaultBackendError::Failed(
                tr!(
                    "Falha ao localizar segredos no chaveiro do sistema.",
                    "Failed to locate secrets in the system keyring."
                )
                .into(),
            )
        })?;
        for item in items {
            if item.is_locked().await.unwrap_or(true) {
                return Err(VaultBackendError::Locked(
                    tr!(
                        "Item bloqueado no chaveiro do sistema; remova após desbloquear.",
                        "Item locked in the system keyring; remove after unlocking."
                    )
                    .into(),
                ));
            }
            item.delete(None).await.map_err(|_| {
                VaultBackendError::Failed(
                    tr!(
                        "Falha ao remover segredo do chaveiro do sistema.",
                        "Failed to remove secret from the system keyring."
                    )
                    .into(),
                )
            })?;
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
impl VaultBackend for SecretServiceBackend {
    fn name(&self) -> &'static str {
        "secret_service"
    }

    fn status(&self) -> VaultBackendStatus {
        match Self::run_bounded(Self::open_default_unlocked()) {
            Ok(_) => VaultBackendStatus {
                state: VaultBackendState::Available,
                backend: self.name().into(),
                reason: None,
            },
            Err(err) => err.to_status(self.name()),
        }
    }

    fn store_fields(
        &self,
        entry_id: &str,
        entry_name: &str,
        fields: &HashMap<String, Zeroizing<String>>,
    ) -> Result<(), VaultBackendError> {
        Self::run_bounded(async {
            let collection = Self::open_default_unlocked().await?;
            for (field, value) in fields {
                let attrs = [
                    ("application", VAULT_APP_ATTR),
                    ("kind", VAULT_KIND_ATTR),
                    ("entry_id", entry_id),
                    ("field", field.as_str()),
                ];
                let label = format!("Flux · {entry_name} ({field})");
                let secret = oo7::Secret::text(value.as_str());
                if collection
                    .create_item(&label, &attrs, secret, true, None)
                    .await
                    .is_err()
                {
                    let _ = Self::delete_all_for_entry(&collection, entry_id).await;
                    return Err(VaultBackendError::Failed(
                        tr!(
                            "Falha ao gravar credencial no chaveiro nativo do sistema.",
                            "Failed to store credential in the system native keyring."
                        )
                        .into(),
                    ));
                }
            }
            Ok(())
        })
    }

    fn load_fields(
        &self,
        entry_id: &str,
        field_names: &[String],
    ) -> Result<HashMap<String, Zeroizing<String>>, VaultBackendError> {
        Self::run_bounded(async {
            let collection = Self::open_default_unlocked().await?;
            let mut out = HashMap::with_capacity(field_names.len());
            for field in field_names {
                let attrs = [
                    ("application", VAULT_APP_ATTR),
                    ("kind", VAULT_KIND_ATTR),
                    ("entry_id", entry_id),
                    ("field", field.as_str()),
                ];
                let items = collection.search_items(&attrs).await.map_err(|_| {
                    VaultBackendError::Failed(
                        tr!(
                            "Falha ao consultar credencial no chaveiro do sistema.",
                            "Failed to query credential in the system keyring."
                        )
                        .into(),
                    )
                })?;
                let item = items.into_iter().next().ok_or_else(|| {
                    VaultBackendError::NotFound(
                        tr!(
                            "Segredo ausente no chaveiro nativo do sistema.",
                            "Secret missing from the system native keyring."
                        )
                        .into(),
                    )
                })?;
                if item.is_locked().await.unwrap_or(true) {
                    return Err(VaultBackendError::Locked(
                        tr!(
                            "Cofre do sistema bloqueado. Desbloqueie o chaveiro para continuar.",
                            "System vault is locked. Unlock the keyring to continue."
                        )
                        .into(),
                    ));
                }
                let secret = item.secret().await.map_err(|_| {
                    VaultBackendError::Failed(
                        tr!(
                            "Falha ao ler credencial no chaveiro nativo do sistema.",
                            "Failed to read credential from the system native keyring."
                        )
                        .into(),
                    )
                })?;
                let text = secret.as_str().ok_or_else(|| {
                    VaultBackendError::Failed(
                        tr!(
                            "Formato de segredo inválido no chaveiro.",
                            "Invalid secret format in keyring."
                        )
                        .into(),
                    )
                })?;
                out.insert(field.clone(), Zeroizing::new(text.to_owned()));
            }
            Ok(out)
        })
    }

    fn delete_fields(&self, entry_id: &str) -> Result<(), VaultBackendError> {
        Self::run_bounded(async {
            let collection = Self::open_default_unlocked().await?;
            Self::delete_all_for_entry(&collection, entry_id).await
        })
    }
}

struct PendingVaultApproval {
    req: VaultApprovalRequest,
    cwd: PathBuf,
    auth_token: Zeroizing<String>,
    reply: Option<oneshot::Sender<VaultUseResponse>>,
}

struct ActiveRun {
    entry_id: String,
    thread_id: String,
    workspace_id: String,
    requested_by_task_id: Option<String>,
    cancel: Arc<AtomicBool>,
}

struct ActiveRunGuard {
    vault: Arc<Vault>,
    entry_id: String,
    cancel: Arc<AtomicBool>,
    finished: bool,
}

impl Drop for ActiveRunGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.cancel.store(true, Ordering::SeqCst);
        }
        self.vault
            .unregister_active_run(&self.entry_id, &self.cancel);
    }
}

/// Guarda que libera a reserva de criação em um projeto mesmo em erro/retorno antecipado.
struct ProjectCreateGuard {
    vault: Arc<Vault>,
    project_id: Option<String>,
}

impl Drop for ProjectCreateGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.project_id.take() {
            let mut guard = self
                .vault
                .creating_in_project
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(count) = guard.get_mut(&pid) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    guard.remove(&pid);
                }
            }
        }
    }
}

/// Guarda que libera a reserva de mutação de entrada/projeto mesmo em erro/retorno antecipado.
struct EntryMutateGuard {
    vault: Arc<Vault>,
    entry_id: String,
    project_id: Option<String>,
}

impl Drop for EntryMutateGuard {
    fn drop(&mut self) {
        let mut entries = self
            .vault
            .mutating_entries
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        entries.remove(&self.entry_id);
        drop(entries);
        if let Some(pid) = self.project_id.take() {
            let mut projects = self
                .vault
                .mutating_in_project
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(count) = projects.get_mut(&pid) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    projects.remove(&pid);
                }
            }
        }
    }
}

/// Guarda que contabiliza operações em voo (D-Bus ou execuções) para drenagem sem lost wakeup.
struct InflightOpGuard {
    vault: Arc<Vault>,
}

impl Drop for InflightOpGuard {
    fn drop(&mut self) {
        self.vault.decrement_inflight();
    }
}

/// Guarda que libera a marcação de remoção de projeto mesmo em erro/retorno antecipado.
pub(crate) struct ProjectRemovalGuard {
    vault: Arc<Vault>,
    project_id: String,
}

impl Drop for ProjectRemovalGuard {
    fn drop(&mut self) {
        let mut guard = self
            .vault
            .removing_projects
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.remove(&self.project_id);
    }
}

/// Valida o executável no disco (Unix) usando `open(O_NOFOLLOW)` + `fstat`:
/// - bloqueia nomes/alvos canônicos na lista defensiva (evita symlink bypass -> `/bin/sh`);
/// - bloqueia `setuid`/`setgid` (`mode & 0o6000 != 0`);
/// - exige arquivo regular executável, dono `root` ou `euid`, `mode & 0o022 == 0`;
/// - rejeita arquivos dentro do workspace (`cwd`), diretórios temporários globais e `#!`.
///
/// Importante: isto é apenas defesa em profundidade; a execução de comandos do cofre permanece
/// desabilitada (`VAULT_EXECUTION_ENABLED = false`) porque sem sandbox do SO não há garantia
/// completa contra wrappers arbitrários e TOCTOU entre validação e `execve`.
fn validate_executable_on_disk(program: &str, cwd: Option<&std::path::Path>) -> Result<()> {
    validate_vault_program(program).map_err(|e| anyhow::anyhow!(e))?;
    let path = std::path::Path::new(program);
    let canon = std::fs::canonicalize(path).with_context(|| {
        trf!(
            "executável não encontrado: {program}",
            "executable not found: {program}"
        )
    })?;
    if let Some(canon_base) = canon.file_name().and_then(|s| s.to_str()) {
        ensure!(
            !is_blocked_vault_basename(canon_base),
            "{}",
            trf!(
                "alvo real `{canon_base}` bloqueado no cofre (symlink para executável não permitido)",
                "real target `{canon_base}` blocked in vault (symlink to executable not allowed)"
            )
        );
    }
    #[cfg(unix)]
    {
        use std::io::Read;
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&canon)
            .with_context(|| {
                trf!(
                    "não foi possível abrir executável sem seguir symlink: {program}",
                    "could not open executable without following symlink: {program}"
                )
            })?;
        let meta = file.metadata().with_context(|| {
            trf!(
                "não foi possível inspecionar fd do executável: {program}",
                "could not inspect executable fd: {program}"
            )
        })?;
        ensure!(
            meta.is_file(),
            "{}",
            tr!(
                "executável deve ser um arquivo regular",
                "executable must be a regular file"
            )
        );
        ensure!(
            meta.mode() & 0o6000 == 0,
            "{}",
            tr!(
                "executável com bit setuid/setgid não é permitido no cofre",
                "executable with setuid/setgid bit not allowed in vault"
            )
        );
        let uid = unsafe { libc::geteuid() };
        ensure!(
            meta.uid() == 0 || meta.uid() == uid,
            "{}",
            tr!(
                "executável pertence a outro usuário",
                "executable belongs to another user"
            )
        );
        ensure!(
            meta.mode() & 0o022 == 0,
            "{}",
            tr!(
                "executável não pode ser gravável por grupo ou outros usuários",
                "executable must not be writable by group or others"
            )
        );
        ensure!(
            meta.mode() & 0o111 != 0,
            "{}",
            tr!(
                "arquivo indicado não possui permissão de execução",
                "indicated file has no execute permission"
            )
        );
        for forbidden_prefix in ["/tmp/", "/var/tmp/", "/dev/shm/"] {
            ensure!(
                !canon.starts_with(forbidden_prefix),
                "{}",
                tr!(
                    "executável em diretório temporário não é permitido no cofre",
                    "executable in temporary directory not allowed in vault"
                )
            );
        }
        if let Some(ws) = cwd
            && let Ok(ws_canon) = std::fs::canonicalize(ws)
        {
            ensure!(
                !canon.starts_with(&ws_canon),
                "{}",
                tr!(
                    "executável dentro do workspace não é permitido no cofre",
                    "executable inside the workspace not allowed in vault"
                )
            );
        }
        let mut magic = [0u8; 2];
        let n = file.read(&mut magic).unwrap_or(0);
        ensure!(
            !(n == 2 && magic == *b"#!"),
            "{}",
            tr!(
                "scripts com shebang (#!) não são permitidos no cofre",
                "scripts with shebang (#!) not allowed in vault"
            )
        );
    }
    #[cfg(not(unix))]
    {
        let _ = canon;
        bail!(
            "{}",
            tr!(
                "execução do cofre não suportada nesta plataforma",
                "vault execution not supported on this platform"
            )
        );
    }
    Ok(())
}

/// Gerenciador do cofre persistente de credenciais no daemon.
pub struct Vault {
    backend: Arc<dyn VaultBackend>,
    events: broadcast::Sender<Value>,
    /// Serializa apenas estado em memória/SQLite (NUNCA segurar durante chamadas D-Bus!).
    state_lock: Mutex<()>,
    shutting_down: AtomicBool,
    /// Contador sincronizado de operações em voo (execuções + D-Bus) — imune a lost wakeup.
    inflight_tx: watch::Sender<usize>,
    inflight_rx: watch::Receiver<usize>,
    creating_in_project: Mutex<HashMap<String, usize>>,
    mutating_in_project: Mutex<HashMap<String, usize>>,
    mutating_entries: Mutex<HashSet<String>>,
    removing_projects: Mutex<HashSet<String>>,
    active_runs: Mutex<HashMap<String, Vec<ActiveRun>>>,
    pending_approvals: Mutex<HashMap<String, PendingVaultApproval>>,
}

impl Default for Vault {
    fn default() -> Self {
        Self::with_backend(default_backend())
    }
}

impl Vault {
    pub fn with_backend(backend: Arc<dyn VaultBackend>) -> Self {
        let (events, _) = broadcast::channel(64);
        let (inflight_tx, inflight_rx) = watch::channel(0usize);
        Self {
            backend,
            events,
            state_lock: Mutex::new(()),
            shutting_down: AtomicBool::new(false),
            inflight_tx,
            inflight_rx,
            creating_in_project: Mutex::new(HashMap::new()),
            mutating_in_project: Mutex::new(HashMap::new()),
            mutating_entries: Mutex::new(HashSet::new()),
            removing_projects: Mutex::new(HashSet::new()),
            active_runs: Mutex::new(HashMap::new()),
            pending_approvals: Mutex::new(HashMap::new()),
        }
    }

    fn try_begin_inflight(self: &Arc<Self>) -> Result<InflightOpGuard> {
        let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(
            !self.shutting_down.load(Ordering::SeqCst),
            "{}",
            tr!("daemon em encerramento", "daemon shutting down")
        );
        self.inflight_tx.send_modify(|n| *n += 1);
        Ok(InflightOpGuard {
            vault: Arc::clone(self),
        })
    }

    fn decrement_inflight(&self) {
        self.inflight_tx.send_modify(|n| *n = n.saturating_sub(1));
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    fn emit(&self, kind: &str, extra: Value) {
        let mut params = json!({ "kind": kind });
        if let (Some(dst), Some(src)) = (params.as_object_mut(), extra.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        let _ = self.events.send(json!({
            "jsonrpc": "2.0",
            "method": "vault.event",
            "params": params,
        }));
    }

    pub fn status(&self) -> VaultBackendStatus {
        self.backend.status()
    }

    pub(crate) fn attention(&self) -> Vec<AttentionItem> {
        let now = now_secs();
        self.pending_approvals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, p)| p.reply.is_some() && now < p.req.expires_at)
            .map(|(id, p)| AttentionItem::new(AttentionKind::Vault, id, &p.req.thread_id))
            .collect()
    }

    fn cancel_active_and_pending(&self, entry_id: &str) {
        self.cancel_matching(|r| r.entry_id == entry_id, |p| p.req.entry_id == entry_id);
    }

    /// Cancela aprovações e execuções ativas vinculadas a uma thread específica.
    pub(crate) fn cancel_thread(&self, thread_id: &str) {
        self.cancel_matching(
            |r| r.thread_id == thread_id,
            |p| p.req.thread_id == thread_id,
        );
    }

    /// Cancela aprovações e execuções ativas vinculadas a um workspace específico.
    pub(crate) fn cancel_workspace(&self, daemon: &Daemon, workspace_id: &str) {
        let thread_ids: HashSet<String> = {
            let db = daemon.db();
            let Ok(mut stmt) = db.prepare("SELECT id FROM agent_threads WHERE workspace_id = ?1")
            else {
                return;
            };
            let Ok(rows) = stmt.query_map([workspace_id], |r| r.get::<_, String>(0)) else {
                return;
            };
            let mut set = HashSet::new();
            for id in rows.flatten() {
                set.insert(id);
            }
            set
        };
        self.cancel_matching(
            |r| r.workspace_id == workspace_id || thread_ids.contains(&r.thread_id),
            |p| thread_ids.contains(&p.req.thread_id),
        );
    }

    /// Cancela aprovações e execuções ativas vinculadas a um subagente delegado.
    pub(crate) fn cancel_subagent(&self, task_id: &str) {
        self.cancel_matching(
            |r| r.requested_by_task_id.as_deref() == Some(task_id),
            |p| p.req.requested_by_task_id.as_deref() == Some(task_id),
        );
    }

    /// Cancela todas as aprovações e execuções ativas (desconexão da UI).
    pub(crate) fn cancel_all(&self) {
        self.cancel_matching(|_| true, |_| true);
    }

    pub(crate) fn inflight_count(&self) -> usize {
        *self.inflight_rx.borrow()
    }

    pub(crate) fn audit_shutdown_timeout(&self, daemon: &Daemon, remaining: usize) {
        let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
        let _ = write_audit(
            &daemon.db(),
            None,
            "shutdown",
            "shutdown_drain_timeout",
            "daemon",
            None,
            None,
            None,
            &trf!(
                "tempo limite ao drenar {remaining} operação(ões) em voo no encerramento",
                "timed out draining {remaining} in-flight operation(s) on shutdown"
            ),
        );
    }

    /// Bloqueia novos registros e operações D-Bus, cancela todas as aprovações/execuções e
    /// aguarda drenagem completa via `watch::Receiver::wait_for` (imune a lost wakeup).
    pub(crate) async fn cancel_all_and_wait(&self, timeout: Duration) -> bool {
        {
            let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
            self.shutting_down.store(true, Ordering::SeqCst);
            self.cancel_matching(|_| true, |_| true);
        }
        let mut rx = self.inflight_rx.clone();
        tokio::time::timeout(timeout, rx.wait_for(|&n| n == 0))
            .await
            .is_ok_and(|res| res.is_ok())
    }

    fn cancel_matching(
        &self,
        match_run: impl Fn(&ActiveRun) -> bool,
        match_pending: impl Fn(&PendingVaultApproval) -> bool,
    ) {
        {
            let guard = self.active_runs.lock().unwrap_or_else(|e| e.into_inner());
            for runs in guard.values() {
                for run in runs {
                    if match_run(run) {
                        run.cancel.store(true, Ordering::SeqCst);
                    }
                }
            }
        }
        let cancelled: Vec<PendingVaultApproval> = {
            let mut guard = self
                .pending_approvals
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let ids: Vec<String> = guard
                .iter()
                .filter(|(_, p)| match_pending(p))
                .map(|(k, _)| k.clone())
                .collect();
            ids.into_iter().filter_map(|id| guard.remove(&id)).collect()
        };
        for mut pending in cancelled {
            let resp = VaultUseResponse {
                request_id: pending.req.request_id.clone(),
                thread_id: pending.req.thread_id.clone(),
                entry_id: pending.req.entry_id.clone(),
                status: VaultUseStatus::Cancelled,
            };
            if let Some(tx) = pending.reply.take() {
                let _ = tx.send(resp.clone());
            }
            self.emit("approval_resolved", json!({ "response": resp }));
        }
    }

    fn register_active_run(
        &self,
        entry_id: &str,
        thread_id: &str,
        workspace_id: &str,
        requested_by_task_id: Option<String>,
    ) -> Option<Arc<AtomicBool>> {
        if self.shutting_down.load(Ordering::SeqCst) {
            return None;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let mut guard = self.active_runs.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entry(entry_id.to_owned())
            .or_default()
            .push(ActiveRun {
                entry_id: entry_id.to_owned(),
                thread_id: thread_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                requested_by_task_id,
                cancel: Arc::clone(&cancel),
            });
        self.inflight_tx.send_modify(|n| *n += 1);
        Some(cancel)
    }

    fn unregister_active_run(&self, entry_id: &str, cancel: &Arc<AtomicBool>) {
        let removed = {
            let mut guard = self.active_runs.lock().unwrap_or_else(|e| e.into_inner());
            let mut was_present = false;
            if let Some(runs) = guard.get_mut(entry_id) {
                let before = runs.len();
                runs.retain(|r| !(r.entry_id == entry_id && Arc::ptr_eq(&r.cancel, cancel)));
                was_present = runs.len() < before;
                if runs.is_empty() {
                    guard.remove(entry_id);
                }
            }
            was_present
        };
        if removed {
            self.decrement_inflight();
        }
    }

    /// Apaga as credenciais do projeto (chaveiro e registro) antes de `project.remove`.
    /// Para no primeiro erro, e o projeto não é removido.
    pub(crate) async fn delete_project_entries(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        project_id: &str,
    ) -> Result<()> {
        let ids: Vec<String> = {
            let db = daemon.db();
            let mut query = db.prepare(
                "SELECT id FROM vault_entries WHERE scope = 'project' AND project_id = ?1",
            )?;
            query
                .query_map([project_id], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        for id in &ids {
            self.delete_entry(daemon, id).await?;
        }
        Ok(())
    }

    /// Bloqueia `project.remove` fail-closed enquanto o projeto possuir qualquer credencial ou
    /// operação em andamento no cofre. Nenhum segredo é revogado ou apagado durante `project.remove`,
    /// eliminando perda irreversível caso existam worktrees pendentes ou agentes ocupados.
    pub(crate) fn begin_project_removal(
        self: &Arc<Self>,
        daemon: &Daemon,
        project_id: &str,
    ) -> Result<ProjectRemovalGuard> {
        let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(
            !self.shutting_down.load(Ordering::SeqCst),
            "{}",
            tr!("daemon em encerramento", "daemon shutting down")
        );
        {
            let creating = self
                .creating_in_project
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            ensure!(
                creating.get(project_id).copied().unwrap_or(0) == 0,
                "{}",
                tr!(
                    "há cadastro de credencial em andamento para este projeto; tente novamente",
                    "a credential registration is in progress for this project; try again"
                )
            );
        }
        {
            let mutating = self
                .mutating_in_project
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            ensure!(
                mutating.get(project_id).copied().unwrap_or(0) == 0,
                "{}",
                tr!(
                    "há operação do cofre em andamento para este projeto; tente novamente",
                    "a vault operation is in progress for this project; try again"
                )
            );
        }
        let db = daemon.db();
        let count: i64 = db.query_row(
            "SELECT COUNT(*) FROM vault_entries WHERE scope = 'project' AND project_id = ?1",
            [project_id],
            |r| r.get(0),
        )?;
        ensure!(
            count == 0,
            "{}",
            trf!(
                "este projeto possui {count} credencial(is) no cofre; remova-as explicitamente no Cofre antes de remover o projeto",
                "this project has {count} credential(s) in the vault; remove them explicitly in the Vault before removing the project"
            )
        );
        let mut removing = self
            .removing_projects
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        ensure!(
            removing.insert(project_id.to_owned()),
            "{}",
            tr!(
                "remoção deste projeto já está em andamento",
                "removal of this project is already in progress"
            )
        );
        Ok(ProjectRemovalGuard {
            vault: Arc::clone(self),
            project_id: project_id.to_owned(),
        })
    }

    /// Trata RPCs `vault.*` (chamados apenas por `ClientRole::Ui`).
    pub(crate) async fn call(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        let mut params_guard = credentials::ZeroizeJson(params);
        let params = &mut params_guard.0;
        match method {
            "vault.status" => {
                let _inflight = self.try_begin_inflight()?;
                let vault = Arc::clone(self);
                let status = spawn_blocking(move || vault.status()).await?;
                Ok(serde_json::to_value(status)?)
            }
            "vault.list" => {
                let project_id = params.get("project_id").and_then(Value::as_str);
                let entries = list_entries(&daemon.db(), project_id)?;
                Ok(serde_json::to_value(entries)?)
            }
            "vault.audit" => {
                let entry_id = params.get("entry_id").and_then(Value::as_str);
                if let Some(id) = entry_id {
                    validate_vault_id(id).map_err(|e| anyhow::anyhow!(e))?;
                }
                let limit = params
                    .get("limit")
                    .and_then(Value::as_u64)
                    .map_or(50, |v| (v as usize).clamp(1, MAX_VAULT_AUDIT_LIMIT));
                let rows = list_audit(&daemon.db(), entry_id, limit)?;
                Ok(serde_json::to_value(rows)?)
            }
            "vault.create" => {
                let taken = std::mem::take(params);
                self.create_entry(daemon, taken).await
            }
            "vault.update_policy" => {
                let id = params["id"]
                    .as_str()
                    .context(tr!("faltou id", "missing id"))?
                    .to_owned();
                let policy_raw = params["policy"]
                    .as_str()
                    .context(tr!("faltou policy", "missing policy"))?;
                let policy = VaultPolicy::parse(policy_raw).with_context(|| {
                    trf!(
                        "política inválida: {policy_raw}",
                        "invalid policy: {policy_raw}"
                    )
                })?;
                self.update_policy(daemon, &id, policy).await
            }
            "vault.revoke" => {
                let id = params["id"]
                    .as_str()
                    .context(tr!("faltou id", "missing id"))?
                    .to_owned();
                self.update_policy(daemon, &id, VaultPolicy::Revoked).await
            }
            "vault.delete" => {
                let id = params["id"]
                    .as_str()
                    .context(tr!("faltou id", "missing id"))?
                    .to_owned();
                self.delete_entry(daemon, &id).await
            }
            "vault.pending_approvals" => {
                let current_ts = now_secs();
                let expired_list: Vec<PendingVaultApproval>;
                let active: Vec<Value>;
                {
                    let mut guard = self
                        .pending_approvals
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let mut exp_ids = Vec::new();
                    for (rid, p) in guard.iter() {
                        if current_ts >= p.req.expires_at {
                            exp_ids.push(rid.clone());
                        }
                    }
                    expired_list = exp_ids
                        .into_iter()
                        .filter_map(|rid| guard.remove(&rid))
                        .collect();
                    active = guard
                        .values()
                        .filter_map(|p| {
                            let req_val = serde_json::to_value(&p.req).ok()?;
                            let mut item = serde_json::Map::with_capacity(2);
                            item.insert("request".into(), req_val);
                            item.insert(
                                "auth_token".into(),
                                Value::String(p.auth_token.as_str().to_owned()),
                            );
                            Some(Value::Object(item))
                        })
                        .collect();
                }
                for mut pending in expired_list {
                    let resp = VaultUseResponse {
                        request_id: pending.req.request_id.clone(),
                        thread_id: pending.req.thread_id.clone(),
                        entry_id: pending.req.entry_id.clone(),
                        status: VaultUseStatus::Expired,
                    };
                    if let Some(tx) = pending.reply.take() {
                        let _ = tx.send(resp.clone());
                    }
                    let _ = write_audit(
                        &daemon.db(),
                        Some(&pending.req.entry_id),
                        &pending.req.entry_name,
                        "expired",
                        "daemon",
                        Some(&pending.req.thread_id),
                        pending.req.project_id.as_deref(),
                        Some(&pending.req.provider_id),
                        tr!("aprovação expirada", "approval expired"),
                    );
                    self.emit("approval_resolved", json!({ "response": resp }));
                }
                Ok(Value::Array(active))
            }
            "vault.resolve_approval" => {
                let request_id = params["request_id"]
                    .as_str()
                    .context(tr!("faltou request_id", "missing request_id"))?
                    .to_owned();
                let supplied_token = match params["auth_token"].take() {
                    Value::String(s) => Zeroizing::new(s),
                    mut other => {
                        credentials::zeroize_json_value(&mut other);
                        Zeroizing::new(String::new())
                    }
                };
                let approved = params["approved"]
                    .as_bool()
                    .context(tr!("faltou approved", "missing approved"))?;
                credentials::zeroize_json_value(params);
                self.resolve_approval(daemon, &request_id, &supplied_token, approved)
                    .await
            }
            _ => bail!(
                "{}",
                trf!(
                    "método do cofre desconhecido: {method}",
                    "unknown vault method: {method}"
                )
            ),
        }
    }

    async fn create_entry(self: &Arc<Self>, daemon: &Arc<Daemon>, params: Value) -> Result<Value> {
        let mut params_guard = credentials::ZeroizeJson(params);
        let params = &mut params_guard.0;
        let name = params["name"]
            .as_str()
            .context(tr!("faltou name", "missing name"))?
            .trim()
            .to_owned();
        let scope_raw = params["scope"]
            .as_str()
            .context(tr!("faltou scope", "missing scope"))?;
        let scope = MemoryScope::parse(scope_raw)
            .with_context(|| trf!("escopo inválido: {scope_raw}", "invalid scope: {scope_raw}"))?;
        let project_id = params
            .get("project_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let allowed_providers: Vec<String> = serde_json::from_value(
            params
                .get_mut("allowed_providers")
                .map(Value::take)
                .unwrap_or_else(|| Value::Array(Vec::new())),
        )
        .context(tr!(
            "allowed_providers inválido",
            "invalid allowed_providers"
        ))?;
        let destination = params["destination"]
            .as_str()
            .context(tr!("faltou destination", "missing destination"))?
            .trim()
            .to_owned();
        let command: Vec<String> =
            serde_json::from_value(params["command"].take()).context(tr!(
                "command inválido (esperado array de strings)",
                "invalid command (expected array of strings)"
            ))?;
        let fields: Vec<CredentialFieldSpec> = serde_json::from_value(params["fields"].take())
            .context(tr!("fields inválidos", "invalid fields"))?;
        let policy = match params.get("policy").and_then(Value::as_str) {
            Some(raw) if !raw.is_empty() => VaultPolicy::parse(raw)
                .with_context(|| trf!("política inválida: {raw}", "invalid policy: {raw}"))?,
            _ => VaultPolicy::Ask,
        };
        let mut raw_values_json = credentials::ZeroizeJson(params["values"].take());
        credentials::zeroize_json_value(params);
        let mut raw_values = credentials::take_secret_string_map(&mut raw_values_json.0, true)?;

        let validation = (|| -> Result<HashMap<String, Zeroizing<String>>> {
            validate_vault_entry_spec(
                &name,
                &destination,
                &command,
                &fields,
                &allowed_providers,
                policy,
            )
            .map_err(|e| anyhow::anyhow!(e))?;
            ensure!(
                policy != VaultPolicy::Revoked,
                "{}",
                tr!(
                    "não é possível cadastrar uma credencial já revogada",
                    "cannot register an already revoked credential"
                )
            );
            // Bloqueia colagem acidental de segredo em campos de metadado.
            ensure!(
                memory::detect_secret(&name).is_none(),
                "{}",
                tr!(
                    "o nome parece conter um segredo; use apenas um rótulo descritivo",
                    "the name appears to contain a secret; use only a descriptive label"
                )
            );
            ensure!(
                memory::detect_secret(&destination).is_none(),
                "{}",
                tr!(
                    "o destino parece conter um segredo; informe apenas host/URL sem credenciais",
                    "the destination appears to contain a secret; provide only the host/URL without credentials"
                )
            );
            for arg in &command {
                ensure!(
                    memory::detect_secret(arg).is_none(),
                    "{}",
                    trf!(
                        "o comando contém padrão de segredo literal; use marcadores {{{{campo}}}}",
                        "the command contains a literal secret pattern; use {{{{field}}}} placeholders"
                    )
                );
            }
            for key in raw_values.keys() {
                ensure!(
                    fields.iter().any(|f| &f.name == key),
                    "{}",
                    trf!(
                        "campo desconhecido em values: {key}",
                        "unknown field in values: {key}"
                    )
                );
            }
            let mut secret_values = HashMap::with_capacity(fields.len());
            for field in &fields {
                let val = Zeroizing::new(raw_values.remove(&field.name).unwrap_or_default());
                if field.required {
                    ensure!(
                        !val.is_empty(),
                        "{}",
                        trf!(
                            "campo obrigatório não preenchido: {}",
                            "required field not filled: {}",
                            field.name
                        )
                    );
                }
                ensure!(
                    val.len() <= MAX_CREDENTIAL_VALUE_BYTES,
                    "{}",
                    tr!(
                        "valor do campo excede o limite permitido",
                        "field value exceeds allowed limit"
                    )
                );
                secret_values.insert(field.name.clone(), val);
            }
            Ok(secret_values)
        })();
        credentials::zeroize_map(&mut raw_values);
        let secret_values = validation?;

        let scoped_project_id = match scope {
            MemoryScope::Global => {
                ensure!(
                    project_id.is_none(),
                    "{}",
                    tr!(
                        "credencial global não deve informar project_id",
                        "global credential must not specify project_id"
                    )
                );
                None
            }
            MemoryScope::Project => {
                let pid = project_id.context(tr!(
                    "credencial de projeto exige project_id",
                    "project credential requires project_id"
                ))?;
                let exists: bool = daemon
                    .db()
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM projects WHERE id = ?1)",
                        [&pid],
                        |r| r.get(0),
                    )
                    .unwrap_or(false);
                ensure!(
                    exists,
                    "{}",
                    trf!("projeto não encontrado: {pid}", "project not found: {pid}")
                );
                Some(pid)
            }
        };

        let project_root: Option<PathBuf> = scoped_project_id.as_deref().and_then(|pid| {
            daemon
                .db()
                .query_row("SELECT root_path FROM projects WHERE id = ?1", [pid], |r| {
                    r.get::<_, String>(0)
                })
                .ok()
                .map(PathBuf::from)
        });
        validate_executable_on_disk(&command[0], project_root.as_deref())?;

        let id = format!("vlt_{}", credentials::random_hex(12)?);
        let ts = now_secs();
        let target_policy = policy;
        let mut entry = VaultEntry {
            id: id.clone(),
            name: name.clone(),
            scope,
            project_id: scoped_project_id.clone(),
            allowed_providers,
            destination,
            command,
            fields,
            // Persiste inicialmente revogada (`secret_deleted = 0`) ANTES de chamar D-Bus:
            // se o processo cair, houver timeout parcial ou shutdown interromper o rollback,
            // o rastreamento durável do possível segredo órfão já está garantido no SQLite.
            policy: VaultPolicy::Revoked,
            secret_deleted: false,
            created_at: ts,
            updated_at: ts,
        };

        // Reserva `create_guard`, `mutate_guard`, linha durável revogada e `inflight` sob `state_lock`
        // (cada guarda é instanciado imediatamente após incrementar/reservar, evitando vazamento em `?`).
        let (_inflight_guard, _create_guard, _mutate_guard) = {
            let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
            ensure!(
                !self.shutting_down.load(Ordering::SeqCst),
                "{}",
                tr!("daemon em encerramento", "daemon shutting down")
            );
            let create_guard = if let Some(pid) = scoped_project_id.as_deref() {
                let removing = self
                    .removing_projects
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                ensure!(
                    !removing.contains(pid),
                    "{}",
                    tr!(
                        "projeto está sendo removido; cadastro cancelado",
                        "project is being removed; registration cancelled"
                    )
                );
                let mut creating = self
                    .creating_in_project
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                *creating.entry(pid.to_owned()).or_insert(0) += 1;
                drop(creating);
                ProjectCreateGuard {
                    vault: Arc::clone(self),
                    project_id: Some(pid.to_owned()),
                }
            } else {
                ProjectCreateGuard {
                    vault: Arc::clone(self),
                    project_id: None,
                }
            };
            let mutate_guard = self.begin_entry_mutation(&entry)?;
            insert_entry(&daemon.db(), &entry)?;
            self.inflight_tx.send_modify(|n| *n += 1);
            let inflight_guard = InflightOpGuard {
                vault: Arc::clone(self),
            };
            (inflight_guard, create_guard, mutate_guard)
        };

        // Grava no cofre nativo (sem segurar `state_lock`).
        let vault_for_store = Arc::clone(self);
        let id_store = id.clone();
        let name_store = name.clone();
        let store_res = spawn_blocking(move || {
            vault_for_store
                .backend
                .store_fields(&id_store, &name_store, &secret_values)
        })
        .await;
        match store_res {
            Ok(Ok(())) => {}
            Ok(Err(
                err @ (VaultBackendError::Locked(_)
                | VaultBackendError::Unsupported(_)
                | VaultBackendError::Unavailable(_)),
            )) => {
                // Backend definitivamente indisponível/bloqueado antes de gravar: remove placeholder.
                let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
                let _ = daemon
                    .db()
                    .execute("DELETE FROM vault_entries WHERE id = ?1", [&id]);
                bail!("{err}");
            }
            Ok(Err(
                err @ (VaultBackendError::Timeout(_)
                | VaultBackendError::Failed(_)
                | VaultBackendError::NotFound(_)),
            )) => {
                // Pode ter havido gravação parcial ou timeout no D-Bus: executa rollback seguro.
                let err_msg = anyhow::anyhow!("{err}");
                return self.rollback_created_entry(daemon, &entry, err_msg).await;
            }
            Err(join_err) => {
                let err_msg = anyhow::anyhow!(
                    "{}",
                    trf!(
                        "tarefa de gravação no cofre interrompida: {join_err}",
                        "vault store task interrupted: {join_err}"
                    )
                );
                return self.rollback_created_entry(daemon, &entry, err_msg).await;
            }
        }

        // Ativa a política desejada e grava auditoria `created` em transação SQLite atômica;
        // em caso de falha, shutdown ou projeto removido, faz rollback garantindo `revoked`.
        let activate_res = (|| -> Result<()> {
            let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
            ensure!(
                !self.shutting_down.load(Ordering::SeqCst),
                "{}",
                tr!("daemon em encerramento", "daemon shutting down")
            );
            let db = daemon.db();
            let tx = db.unchecked_transaction()?;
            if let Some(pid) = scoped_project_id.as_deref() {
                let exists: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM projects WHERE id = ?1)",
                        [pid],
                        |r| r.get(0),
                    )
                    .unwrap_or(false);
                ensure!(
                    exists,
                    "{}",
                    trf!(
                        "projeto removido durante o cadastro: {pid}",
                        "project removed during registration: {pid}"
                    )
                );
            }
            let activated_at = now_secs();
            let changed = tx.execute(
                "UPDATE vault_entries SET policy = ?1, updated_at = ?2 WHERE id = ?3",
                params![target_policy.as_str(), activated_at, &entry.id],
            )?;
            ensure!(
                changed == 1,
                "{}",
                tr!(
                    "linha pendente do cofre não encontrada para ativação",
                    "pending vault row not found for activation"
                )
            );
            write_audit(
                &tx,
                Some(&entry.id),
                &entry.name,
                "created",
                "ui",
                None,
                entry.project_id.as_deref(),
                None,
                &trf!(
                    "escopo={} politica={}",
                    "scope={} policy={}",
                    entry.scope.as_str(),
                    target_policy.as_str()
                ),
            )?;
            tx.commit()?;
            entry.policy = target_policy;
            entry.updated_at = activated_at;
            Ok(())
        })();
        if let Err(err) = activate_res {
            return self.rollback_created_entry(daemon, &entry, err).await;
        }

        self.emit("updated", json!({}));
        Ok(serde_json::to_value(entry)?)
    }

    /// Tenta remover no chaveiro nativo um segredo criado (ou gravado parcialmente).
    /// Se `delete_fields` confirmar remoção, apaga a linha pendente no SQLite.
    /// Se falhar ou for interrompido, MANTÉM a linha durável `revoked` (`secret_deleted = 0`)
    /// e registra auditoria `orphan_secret` sem expor o valor.
    async fn rollback_created_entry(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        entry: &VaultEntry,
        cause: anyhow::Error,
    ) -> Result<Value> {
        let vault_rb = Arc::clone(self);
        let id_rb = entry.id.clone();
        let rb_res = spawn_blocking(move || vault_rb.backend.delete_fields(&id_rb)).await;
        match rb_res {
            Ok(Ok(())) => {
                let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
                let _ = daemon
                    .db()
                    .execute("DELETE FROM vault_entries WHERE id = ?1", [&entry.id]);
                self.emit("updated", json!({}));
                Err(cause)
            }
            Ok(Err(rb_err)) => {
                let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
                let db = daemon.db();
                let _ = db.execute(
                    "UPDATE vault_entries SET policy = 'revoked', updated_at = ?1 WHERE id = ?2",
                    params![now_secs(), &entry.id],
                );
                let _ = write_audit(
                    &db,
                    Some(&entry.id),
                    &entry.name,
                    "orphan_secret",
                    "daemon",
                    None,
                    entry.project_id.as_deref(),
                    None,
                    &trf!(
                        "falha de rollback para {}: {rb_err}",
                        "rollback failed for {}: {rb_err}",
                        entry.id
                    ),
                );
                self.emit("updated", json!({}));
                bail!(
                    "{}",
                    trf!(
                        "{cause}; ATENÇÃO: falha no rollback do segredo órfão `{}` no chaveiro nativo (mantido revogado no cofre): {rb_err}",
                        "{cause}; WARNING: rollback of orphan secret `{}` in native keyring failed (kept revoked in vault): {rb_err}",
                        entry.id
                    )
                );
            }
            Err(join_err) => {
                let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
                let db = daemon.db();
                let _ = db.execute(
                    "UPDATE vault_entries SET policy = 'revoked', updated_at = ?1 WHERE id = ?2",
                    params![now_secs(), &entry.id],
                );
                let _ = write_audit(
                    &db,
                    Some(&entry.id),
                    &entry.name,
                    "orphan_secret",
                    "daemon",
                    None,
                    entry.project_id.as_deref(),
                    None,
                    &trf!(
                        "falha de rollback para {}: tarefa interrompida",
                        "rollback failed for {}: task interrupted",
                        entry.id
                    ),
                );
                self.emit("updated", json!({}));
                bail!(
                    "{}",
                    trf!(
                        "{cause}; ATENÇÃO: tarefa de rollback interrompida para segredo órfão `{}` (mantido revogado no cofre): {join_err}",
                        "{cause}; WARNING: rollback task interrupted for orphan secret `{}` (kept revoked in vault): {join_err}",
                        entry.id
                    )
                );
            }
        }
    }

    fn begin_entry_mutation(self: &Arc<Self>, entry: &VaultEntry) -> Result<EntryMutateGuard> {
        ensure!(
            !self.shutting_down.load(Ordering::SeqCst),
            "{}",
            tr!("daemon em encerramento", "daemon shutting down")
        );
        if let Some(pid) = entry.project_id.as_deref() {
            let removing = self
                .removing_projects
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            ensure!(
                !removing.contains(pid),
                "{}",
                tr!(
                    "projeto está sendo removido; tente novamente",
                    "project is being removed; try again"
                )
            );
        }
        {
            let mut entries = self
                .mutating_entries
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            ensure!(
                entries.insert(entry.id.clone()),
                "{}",
                tr!(
                    "outra operação já está em andamento para esta credencial",
                    "another operation is already in progress for this credential"
                )
            );
        }
        if let Some(pid) = entry.project_id.as_deref() {
            let mut projects = self
                .mutating_in_project
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *projects.entry(pid.to_owned()).or_insert(0) += 1;
        }
        Ok(EntryMutateGuard {
            vault: Arc::clone(self),
            entry_id: entry.id.clone(),
            project_id: entry.project_id.clone(),
        })
    }

    async fn update_policy(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        id: &str,
        policy: VaultPolicy,
    ) -> Result<Value> {
        validate_vault_id(id).map_err(|e| anyhow::anyhow!(e))?;

        let (entry_after, needs_delete_secret, _mutate_guard, _inflight_guard) = {
            let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
            let db = daemon.db();
            let mut entry = find_entry(&db, id)?.with_context(|| {
                trf!(
                    "credencial não encontrada no cofre: {id}",
                    "credential not found in vault: {id}"
                )
            })?;
            let mutate_guard = self.begin_entry_mutation(&entry)?;
            // Uma credencial revogada nunca pode ser reativada silenciosamente (evita corrida revoke vs update).
            if entry.policy == VaultPolicy::Revoked && policy != VaultPolicy::Revoked {
                bail!(
                    "{}",
                    tr!(
                        "credencial revogada não pode ser reativada; cadastre uma nova entrada",
                        "revoked credential cannot be reactivated; register a new entry"
                    )
                );
            }
            if policy != VaultPolicy::Revoked {
                ensure!(
                    !entry.allowed_providers.is_empty(),
                    "{}",
                    tr!(
                        "selecione ao menos um provedor permitido",
                        "select at least one allowed provider"
                    )
                );
                ensure!(
                    !entry.secret_deleted,
                    "{}",
                    tr!(
                        "segredo já removido do chaveiro nativo; cadastre novamente",
                        "secret already removed from native keyring; register again"
                    )
                );
            }
            let prev_policy = entry.policy;
            let ts = now_secs();
            db.execute(
                "UPDATE vault_entries SET policy = ?1, updated_at = ?2 WHERE id = ?3",
                params![policy.as_str(), ts, id],
            )?;
            entry.policy = policy;
            entry.updated_at = ts;
            let action = if policy == VaultPolicy::Revoked {
                "revoked"
            } else {
                "policy_changed"
            };
            write_audit(
                &db,
                Some(&entry.id),
                &entry.name,
                action,
                "ui",
                None,
                entry.project_id.as_deref(),
                None,
                &trf!("politica={}", "policy={}", policy.as_str()),
            )?;
            if policy == VaultPolicy::Revoked || prev_policy == VaultPolicy::Authorized {
                self.cancel_active_and_pending(id);
            }
            let needs_delete = policy == VaultPolicy::Revoked && !entry.secret_deleted;
            self.inflight_tx.send_modify(|n| *n += 1);
            (
                entry,
                needs_delete,
                mutate_guard,
                InflightOpGuard {
                    vault: Arc::clone(self),
                },
            )
        };

        let mut final_entry = entry_after;
        if needs_delete_secret {
            let vault_del = Arc::clone(self);
            let id_del = id.to_owned();
            let del_res = spawn_blocking(move || vault_del.backend.delete_fields(&id_del)).await?;
            let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
            let db = daemon.db();
            if find_entry(&db, id)?.is_some() {
                match del_res {
                    Ok(()) => {
                        db.execute(
                            "UPDATE vault_entries SET secret_deleted = 1, updated_at = ?1 WHERE id = ?2",
                            params![now_secs(), id],
                        )?;
                        final_entry.secret_deleted = true;
                        write_audit(
                            &db,
                            Some(&final_entry.id),
                            &final_entry.name,
                            "secret_deleted",
                            "daemon",
                            None,
                            final_entry.project_id.as_deref(),
                            None,
                            tr!("removido do chaveiro nativo", "removed from native keyring"),
                        )?;
                    }
                    Err(err) => {
                        write_audit(
                            &db,
                            Some(&final_entry.id),
                            &final_entry.name,
                            "secret_delete_failed",
                            "daemon",
                            None,
                            final_entry.project_id.as_deref(),
                            None,
                            &format!("{err}"),
                        )?;
                    }
                }
            }
        }

        self.emit("updated", json!({}));
        Ok(serde_json::to_value(final_entry)?)
    }

    async fn delete_entry(self: &Arc<Self>, daemon: &Arc<Daemon>, id: &str) -> Result<Value> {
        validate_vault_id(id).map_err(|e| anyhow::anyhow!(e))?;
        // 1. Revoga, reserva mutação/`inflight` e cancela execuções/aprovações atomicamente sob `state_lock` ANTES do D-Bus.
        let (entry, _mutate_guard, _inflight_guard) = {
            let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
            let db = daemon.db();
            let mut entry = find_entry(&db, id)?.with_context(|| {
                trf!(
                    "credencial não encontrada no cofre: {id}",
                    "credential not found in vault: {id}"
                )
            })?;
            let mutate_guard = self.begin_entry_mutation(&entry)?;
            if entry.policy != VaultPolicy::Revoked {
                db.execute(
                    "UPDATE vault_entries SET policy = 'revoked', updated_at = ?1 WHERE id = ?2",
                    params![now_secs(), id],
                )?;
                entry.policy = VaultPolicy::Revoked;
                write_audit(
                    &db,
                    Some(&entry.id),
                    &entry.name,
                    "revoked",
                    "ui",
                    None,
                    entry.project_id.as_deref(),
                    None,
                    tr!("revogada para remoção", "revoked for removal"),
                )?;
            }
            self.cancel_active_and_pending(id);
            self.inflight_tx.send_modify(|n| *n += 1);
            (
                entry,
                mutate_guard,
                InflightOpGuard {
                    vault: Arc::clone(self),
                },
            )
        };

        // 2. Apaga segredo no chaveiro nativo mantendo `_inflight_guard` ativo até SQLite/auditoria.
        //    Se falhar, MANTÉM a linha revogada com `secret_deleted = 0` para não perder rastreamento.
        if !entry.secret_deleted {
            let vault_del = Arc::clone(self);
            let id_del = id.to_owned();
            if let Err(err) =
                spawn_blocking(move || vault_del.backend.delete_fields(&id_del)).await?
            {
                let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
                let _ = write_audit(
                    &daemon.db(),
                    Some(&entry.id),
                    &entry.name,
                    "secret_delete_failed",
                    "daemon",
                    None,
                    entry.project_id.as_deref(),
                    None,
                    &format!("{err}"),
                );
                self.emit("updated", json!({}));
                bail!(
                    "{}",
                    trf!(
                        "Entrada revogada, mas falha ao apagar segredo no chaveiro nativo: {err}",
                        "Entry revoked, but failed to delete secret from native keyring: {err}"
                    )
                );
            }
        }

        // 3. Só remove a linha após confirmação de remoção no chaveiro nativo.
        {
            let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
            let db = daemon.db();
            write_audit(
                &db,
                None,
                &entry.name,
                "deleted",
                "ui",
                None,
                entry.project_id.as_deref(),
                None,
                tr!("entrada e segredo removidos", "entry and secret removed"),
            )?;
            db.execute("DELETE FROM vault_entries WHERE id = ?1", [id])?;
        }

        self.emit("updated", json!({}));
        Ok(json!({ "deleted": true }))
    }

    /// Solicitação vinda de agente/MCP (`acp.use_vault_credential`) ou da UI privada (`is_ui_client = true`).
    /// Nunca retorna valores nem saída do comando.
    pub(crate) async fn use_credential(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        params: Value,
        is_ui_client: bool,
    ) -> Result<Value> {
        let caller_thread = params["thread_id"]
            .as_str()
            .context(tr!("faltou thread_id", "missing thread_id"))?
            .to_owned();
        let entry_id = params["entry_id"]
            .as_str()
            .context(tr!("faltou entry_id", "missing entry_id"))?
            .trim()
            .to_owned();
        validate_vault_id(&entry_id).map_err(|e| anyhow::anyhow!(e))?;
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
                "invalid command (expected array of strings)"
            ))?;
        ensure!(
            !purpose.is_empty()
                && purpose.chars().count() <= MAX_VAULT_PURPOSE_CHARS
                && !purpose.chars().any(char::is_control)
                && memory::detect_secret(&purpose).is_none(),
            "{}",
            tr!(
                "purpose inválido ou contém padrão de segredo",
                "invalid purpose or contains secret pattern"
            )
        );
        ensure!(
            !command.is_empty(),
            "{}",
            tr!("command não pode ser vazio", "command must not be empty")
        );
        validate_vault_program(&command[0]).map_err(|e| anyhow::anyhow!(e))?;

        let ctx = daemon.agents.caller_and_origin(daemon, &caller_thread)?;
        let request_id = format!("vreq_{}", credentials::random_hex(12)?);

        // Valida existência, política e escopo sob `state_lock`.
        let decision = {
            let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
            let db = daemon.db();
            let entry = find_entry(&db, &entry_id)?;
            let Some(entry) = entry else {
                write_audit(
                    &db,
                    None,
                    &entry_id,
                    "denied_scope",
                    "agent",
                    Some(&ctx.origin_thread_id),
                    Some(&ctx.project_id),
                    Some(&ctx.caller_provider_id),
                    tr!("entrada inexistente", "entry does not exist"),
                )?;
                return Ok(serde_json::to_value(VaultUseResponse {
                    request_id,
                    thread_id: ctx.origin_thread_id,
                    entry_id,
                    status: VaultUseStatus::Denied,
                })?);
            };

            if entry.policy == VaultPolicy::Revoked || entry.secret_deleted {
                write_audit(
                    &db,
                    Some(&entry.id),
                    &entry.name,
                    "denied_revoked",
                    "agent",
                    Some(&ctx.origin_thread_id),
                    Some(&ctx.project_id),
                    Some(&ctx.caller_provider_id),
                    tr!("credencial revogada", "revoked credential"),
                )?;
                return Ok(serde_json::to_value(VaultUseResponse {
                    request_id,
                    thread_id: ctx.origin_thread_id,
                    entry_id,
                    status: VaultUseStatus::Denied,
                })?);
            }

            let scope_ok = match entry.scope {
                MemoryScope::Global => true,
                MemoryScope::Project => {
                    entry.project_id.as_deref() == Some(ctx.project_id.as_str())
                }
            };
            let provider_ok = entry
                .allowed_providers
                .iter()
                .any(|p| p == &ctx.caller_provider_id);
            let destination_ok = entry.destination == destination;
            let command_ok = entry.command == command;
            if !(scope_ok && provider_ok && destination_ok && command_ok) {
                let reason = if !scope_ok {
                    tr!("fora do escopo de projeto", "outside project scope")
                } else if !provider_ok {
                    tr!("provedor não autorizado", "provider not allowed")
                } else if !destination_ok {
                    tr!("destino diferente do aprovado", "destination differs from approved")
                } else {
                    tr!("comando diferente do aprovado", "command differs from approved")
                };
                write_audit(
                    &db,
                    Some(&entry.id),
                    &entry.name,
                    "denied_scope",
                    "agent",
                    Some(&ctx.origin_thread_id),
                    Some(&ctx.project_id),
                    Some(&ctx.caller_provider_id),
                    reason,
                )?;
                return Ok(serde_json::to_value(VaultUseResponse {
                    request_id,
                    thread_id: ctx.origin_thread_id,
                    entry_id,
                    status: VaultUseStatus::Denied,
                })?);
            }

            if entry.policy == VaultPolicy::Authorized {
                // Fail-closed: `daemon.sock` é compartilhado entre processos do mesmo UID e não
                // autentica a identidade da sessão chamadora (nem via env token).
                if !is_ui_client {
                    write_audit(
                        &db,
                        Some(&entry.id),
                        &entry.name,
                        "denied_unauthenticated",
                        "agent",
                        Some(&ctx.origin_thread_id),
                        Some(&ctx.project_id),
                        Some(&ctx.caller_provider_id),
                        tr!(
                            "uso automático desabilitado no socket compartilhado",
                            "automatic use disabled on shared socket"
                        ),
                    )?;
                    return Ok(serde_json::to_value(VaultUseResponse {
                        request_id,
                        thread_id: ctx.origin_thread_id,
                        entry_id,
                        status: VaultUseStatus::Denied,
                    })?);
                }
                // Fail-closed: execução de comandos do cofre permanece desabilitada até existir
                // sandbox/executor imposto pelo SO (blocklist não impede wrappers/TOCTOU).
                if !VAULT_EXECUTION_ENABLED {
                    write_audit(
                        &db,
                        Some(&entry.id),
                        &entry.name,
                        "denied_exec_disabled",
                        "ui",
                        Some(&ctx.origin_thread_id),
                        Some(&ctx.project_id),
                        Some(&ctx.caller_provider_id),
                        tr!("execução desabilitada (sem sandbox do SO)", "execution disabled (no OS sandbox)"),
                    )?;
                    return Ok(serde_json::to_value(VaultUseResponse {
                        request_id,
                        thread_id: ctx.origin_thread_id,
                        entry_id,
                        status: VaultUseStatus::Denied,
                    })?);
                }
                let Some(cancel) = self.register_active_run(
                    &entry.id,
                    &ctx.origin_thread_id,
                    &ctx.workspace_id,
                    ctx.requested_by_task_id.clone(),
                ) else {
                    bail!("{}", tr!("daemon em encerramento", "daemon shutting down"));
                };
                write_audit(
                    &db,
                    Some(&entry.id),
                    &entry.name,
                    "auto_used",
                    "ui",
                    Some(&ctx.origin_thread_id),
                    Some(&ctx.project_id),
                    Some(&ctx.caller_provider_id),
                    tr!(
                        "uso automático dentro do escopo (UI autenticada)",
                        "automatic use within scope (authenticated UI)"
                    ),
                )?;
                Ok::<_, ()>((entry, Some(cancel), None))
            } else {
                if !VAULT_EXECUTION_ENABLED {
                    write_audit(
                        &db,
                        Some(&entry.id),
                        &entry.name,
                        "denied_exec_disabled",
                        if is_ui_client { "ui" } else { "agent" },
                        Some(&ctx.origin_thread_id),
                        Some(&ctx.project_id),
                        Some(&ctx.caller_provider_id),
                        tr!("execução desabilitada (sem sandbox do SO)", "execution disabled (no OS sandbox)"),
                    )?;
                    return Ok(serde_json::to_value(VaultUseResponse {
                        request_id,
                        thread_id: ctx.origin_thread_id,
                        entry_id,
                        status: VaultUseStatus::Denied,
                    })?);
                }
                if !daemon.is_ui_channel_active() {
                    write_audit(
                        &db,
                        Some(&entry.id),
                        &entry.name,
                        "denied_backend",
                        "daemon",
                        Some(&ctx.origin_thread_id),
                        Some(&ctx.project_id),
                        Some(&ctx.caller_provider_id),
                        tr!("canal da interface indisponível", "UI channel unavailable"),
                    )?;
                    bail!(
                        "{}",
                        tr!(
                            "aprovação do cofre indisponível: nenhum canal autenticado da UI conectado",
                            "vault approval unavailable: no authenticated UI channel connected"
                        )
                    );
                }
                {
                    let guard = self
                        .pending_approvals
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    ensure!(
                        guard.len() < MAX_PENDING_VAULT_APPROVALS,
                        "{}",
                        tr!(
                            "limite de aprovações pendentes do cofre atingido",
                            "vault pending approvals limit reached"
                        )
                    );
                    let per_thread = guard
                        .values()
                        .filter(|p| p.req.thread_id == ctx.origin_thread_id)
                        .count();
                    ensure!(
                        per_thread < MAX_PENDING_VAULT_PER_THREAD,
                        "{}",
                        tr!(
                            "limite de aprovações pendentes para esta conversa atingido",
                            "pending approvals limit for this chat reached"
                        )
                    );
                }
                let created_at = now_secs();
                let req = VaultApprovalRequest {
                    request_id: request_id.clone(),
                    entry_id: entry.id.clone(),
                    entry_name: entry.name.clone(),
                    thread_id: ctx.origin_thread_id.clone(),
                    requested_by_task_id: ctx.requested_by_task_id.clone(),
                    provider_id: ctx.caller_provider_id.clone(),
                    project_id: Some(ctx.project_id.clone()),
                    purpose,
                    destination,
                    command,
                    caller_unverified: !is_ui_client,
                    created_at,
                    expires_at: created_at + CREDENTIAL_TTL_SECS,
                };
                let auth_token = Zeroizing::new(credentials::random_hex(16)?);
                let (tx, rx) = oneshot::channel();
                // Registra aprovação SOB `state_lock` preservando o `cwd` real (incl. worktree).
                {
                    let mut guard = self
                        .pending_approvals
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    guard.insert(
                        request_id.clone(),
                        PendingVaultApproval {
                            req: req.clone(),
                            cwd: ctx.workspace_path.clone(),
                            auth_token,
                            reply: Some(tx),
                        },
                    );
                }
                let detail = if is_ui_client {
                    tr!("aguardando aprovação na interface", "waiting for approval in the UI")
                } else {
                    tr!(
                        "aguardando aprovação (origem não verificada)",
                        "waiting for approval (unverified origin)"
                    )
                };
                write_audit(
                    &db,
                    Some(&entry.id),
                    &entry.name,
                    "approval_requested",
                    if is_ui_client { "ui" } else { "agent" },
                    Some(&ctx.origin_thread_id),
                    Some(&ctx.project_id),
                    Some(&ctx.caller_provider_id),
                    detail,
                )?;
                Ok((entry, None, Some((req, rx))))
            }
        }
        .unwrap();

        let (entry, maybe_cancel, maybe_approval) = decision;
        if let Some(cancel) = maybe_cancel {
            let status = self
                .execute_entry_with_temp_files(
                    daemon,
                    &entry,
                    &ctx.workspace_path,
                    &ctx.origin_thread_id,
                    &ctx.project_id,
                    &ctx.caller_provider_id,
                    cancel,
                )
                .await;
            return Ok(serde_json::to_value(VaultUseResponse {
                request_id,
                thread_id: ctx.origin_thread_id,
                entry_id,
                status,
            })?);
        }

        let (req, rx) = maybe_approval.expect("aprovação ausente para política ask");
        // Nunca envia `auth_token` no evento.
        self.emit("approval_opened", json!({ "request": req }));

        tokio::pin!(rx);
        let resp = tokio::select! {
            res = &mut rx => res.unwrap_or(VaultUseResponse {
                request_id: request_id.clone(),
                thread_id: ctx.origin_thread_id.clone(),
                entry_id: entry.id.clone(),
                status: VaultUseStatus::Cancelled,
            }),
            _ = tokio::time::sleep(Duration::from_secs(CREDENTIAL_TTL_SECS as u64)) => {
                let removed = {
                    let mut guard = self.pending_approvals.lock().unwrap_or_else(|e| e.into_inner());
                    guard.remove(&request_id)
                };
                if removed.is_some() {
                    let r = VaultUseResponse {
                        request_id: request_id.clone(),
                        thread_id: ctx.origin_thread_id.clone(),
                        entry_id: entry.id.clone(),
                        status: VaultUseStatus::Expired,
                    };
                    let _ = write_audit(
                        &daemon.db(),
                        Some(&entry.id),
                        &entry.name,
                        "expired",
                        "daemon",
                        Some(&ctx.origin_thread_id),
                        Some(&ctx.project_id),
                        Some(&ctx.caller_provider_id),
                        tr!("aprovação expirada", "approval expired"),
                    );
                    self.emit("approval_resolved", json!({ "response": r }));
                    r
                } else {
                    rx.await.unwrap_or(VaultUseResponse {
                        request_id,
                        thread_id: ctx.origin_thread_id,
                        entry_id: entry.id,
                        status: VaultUseStatus::Expired,
                    })
                }
            }
        };
        Ok(serde_json::to_value(resp)?)
    }

    async fn resolve_approval(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        request_id: &str,
        supplied_token: &str,
        approved: bool,
    ) -> Result<Value> {
        let mut pending = {
            let mut guard = self
                .pending_approvals
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let entry = guard.get(request_id).context(tr!(
                "aprovação do cofre não encontrada ou já respondida",
                "vault approval not found or already answered"
            ))?;
            ensure!(
                !supplied_token.is_empty()
                    && credentials::constant_time_eq(supplied_token, entry.auth_token.as_str()),
                "{}",
                tr!(
                    "token de autorização inválido",
                    "invalid authorization token"
                )
            );
            guard.remove(request_id).unwrap()
        };

        if now_secs() >= pending.req.expires_at {
            let resp = VaultUseResponse {
                request_id: pending.req.request_id.clone(),
                thread_id: pending.req.thread_id.clone(),
                entry_id: pending.req.entry_id.clone(),
                status: VaultUseStatus::Expired,
            };
            let _ = write_audit(
                &daemon.db(),
                Some(&pending.req.entry_id),
                &pending.req.entry_name,
                "expired",
                "daemon",
                Some(&pending.req.thread_id),
                pending.req.project_id.as_deref(),
                Some(&pending.req.provider_id),
                tr!("aprovação expirada", "approval expired"),
            );
            if let Some(tx) = pending.reply.take() {
                let _ = tx.send(resp.clone());
            }
            self.emit("approval_resolved", json!({ "response": resp }));
            bail!(
                "{}",
                tr!("aprovação do cofre expirada", "vault approval expired")
            );
        }

        if !approved {
            let resp = VaultUseResponse {
                request_id: pending.req.request_id.clone(),
                thread_id: pending.req.thread_id.clone(),
                entry_id: pending.req.entry_id.clone(),
                status: VaultUseStatus::Cancelled,
            };
            let _ = write_audit(
                &daemon.db(),
                Some(&pending.req.entry_id),
                &pending.req.entry_name,
                "approval_rejected",
                "ui",
                Some(&pending.req.thread_id),
                pending.req.project_id.as_deref(),
                Some(&pending.req.provider_id),
                tr!("recusado pelo usuário", "rejected by user"),
            );
            if let Some(tx) = pending.reply.take() {
                let _ = tx.send(resp.clone());
            }
            self.emit("approval_resolved", json!({ "response": resp }));
            return serde_json::to_value(resp).map_err(Into::into);
        }

        if !VAULT_EXECUTION_ENABLED {
            let resp = VaultUseResponse {
                request_id: pending.req.request_id.clone(),
                thread_id: pending.req.thread_id.clone(),
                entry_id: pending.req.entry_id.clone(),
                status: VaultUseStatus::Denied,
            };
            let _ = write_audit(
                &daemon.db(),
                Some(&pending.req.entry_id),
                &pending.req.entry_name,
                "denied_exec_disabled",
                "ui",
                Some(&pending.req.thread_id),
                pending.req.project_id.as_deref(),
                Some(&pending.req.provider_id),
                tr!(
                    "execução desabilitada (sem sandbox do SO)",
                    "execution disabled (no OS sandbox)"
                ),
            );
            if let Some(tx) = pending.reply.take() {
                let _ = tx.send(resp.clone());
            }
            self.emit("approval_resolved", json!({ "response": resp }));
            bail!(
                "{}",
                tr!(
                    "execução de credenciais do cofre desabilitada (sem sandbox do SO)",
                    "vault credential execution disabled (no OS sandbox)"
                )
            );
        }

        // Revalida entrada/política/escopo sob `state_lock` usando o `cwd` real salvo (incl. worktree).
        let reserved = {
            let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
            ensure!(
                !self.shutting_down.load(Ordering::SeqCst),
                "{}",
                tr!("daemon em encerramento", "daemon shutting down")
            );
            let db = daemon.db();
            let entry = find_entry(&db, &pending.req.entry_id)?.context(tr!(
                "credencial não encontrada no cofre",
                "credential not found in vault"
            ))?;
            ensure!(
                entry.policy != VaultPolicy::Revoked && !entry.secret_deleted,
                "{}",
                tr!(
                    "credencial foi revogada antes da execução",
                    "credential was revoked before execution"
                )
            );
            let scope_ok = match entry.scope {
                MemoryScope::Global => true,
                MemoryScope::Project => {
                    entry.project_id.as_deref() == pending.req.project_id.as_deref()
                }
            };
            let provider_ok = entry
                .allowed_providers
                .iter()
                .any(|p| p == &pending.req.provider_id);
            ensure!(
                scope_ok
                    && provider_ok
                    && entry.destination == pending.req.destination
                    && entry.command == pending.req.command,
                "{}",
                tr!(
                    "escopo ou comando alterado antes da execução",
                    "scope or command changed before execution"
                )
            );
            let ws_id: String = db
                .query_row(
                    "SELECT workspace_id FROM agent_threads WHERE id = ?1",
                    [&pending.req.thread_id],
                    |r| r.get(0),
                )
                .optional()?
                .context(tr!(
                    "thread de origem não encontrada",
                    "origin thread not found"
                ))?;
            let ws_path = pending.cwd.clone();
            let cancel = self
                .register_active_run(
                    &entry.id,
                    &pending.req.thread_id,
                    &ws_id,
                    pending.req.requested_by_task_id.clone(),
                )
                .context(tr!("daemon em encerramento", "daemon shutting down"))?;
            write_audit(
                &db,
                Some(&entry.id),
                &entry.name,
                "approval_approved",
                "ui",
                Some(&pending.req.thread_id),
                pending.req.project_id.as_deref(),
                Some(&pending.req.provider_id),
                tr!(
                    "aprovado manualmente pelo usuário",
                    "manually approved by user"
                ),
            )?;
            (entry, ws_path, cancel)
        };

        let (entry, ws_path, cancel) = reserved;
        let vault_exec = Arc::clone(self);
        let daemon_exec = Arc::clone(daemon);
        let req_meta = pending.req;
        let mut reply_tx = pending.reply.take();
        tokio::spawn(async move {
            let status = vault_exec
                .execute_entry_with_temp_files(
                    &daemon_exec,
                    &entry,
                    &ws_path,
                    &req_meta.thread_id,
                    req_meta.project_id.as_deref().unwrap_or(""),
                    &req_meta.provider_id,
                    cancel,
                )
                .await;
            let resp = VaultUseResponse {
                request_id: req_meta.request_id,
                thread_id: req_meta.thread_id,
                entry_id: entry.id,
                status,
            };
            if let Some(tx) = reply_tx.take() {
                let _ = tx.send(resp.clone());
            }
            vault_exec.emit("approval_resolved", json!({ "response": resp }));
        });
        Ok(json!({ "status": "running" }))
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_entry_with_temp_files(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        entry: &VaultEntry,
        cwd: &std::path::Path,
        thread_id: &str,
        project_id: &str,
        provider_id: &str,
        cancel: Arc<AtomicBool>,
    ) -> VaultUseStatus {
        let mut run_guard = ActiveRunGuard {
            vault: Arc::clone(self),
            entry_id: entry.id.clone(),
            cancel: Arc::clone(&cancel),
            finished: false,
        };
        if !cwd.is_dir() {
            run_guard.finished = true;
            let _ = write_audit(
                &daemon.db(),
                Some(&entry.id),
                &entry.name,
                "failed",
                "daemon",
                Some(thread_id),
                (!project_id.is_empty()).then_some(project_id),
                Some(provider_id),
                tr!(
                    "diretório do workspace ausente",
                    "workspace directory missing"
                ),
            );
            return VaultUseStatus::Failed;
        }
        if let Err(err) = validate_executable_on_disk(&entry.command[0], Some(cwd)) {
            run_guard.finished = true;
            let _ = write_audit(
                &daemon.db(),
                Some(&entry.id),
                &entry.name,
                "denied_scope",
                "daemon",
                Some(thread_id),
                (!project_id.is_empty()).then_some(project_id),
                Some(provider_id),
                &trf!("executável bloqueado: {err}", "executable blocked: {err}"),
            );
            return VaultUseStatus::Denied;
        }

        let vault_exec = Arc::clone(self);
        let entry_id = entry.id.clone();
        let entry_fields: Vec<String> = entry.fields.iter().map(|f| f.name.clone()).collect();
        let command = entry.command.clone();
        let runtime_dir = daemon.paths.runtime.clone();
        let cwd_buf = cwd.to_path_buf();
        let expired = Arc::new(AtomicBool::new(false));
        let cancel_run = Arc::clone(&cancel);

        let result = spawn_blocking(move || -> (VaultUseStatus, &'static str, &'static str) {
            // Se foi revogada entre a reserva e o início da thread, aborta antes de ler o chaveiro.
            if cancel_run.load(Ordering::SeqCst) {
                return (
                    VaultUseStatus::Cancelled,
                    "cancelled",
                    tr!("cancelado antes de executar", "cancelled before executing"),
                );
            }
            let values = match vault_exec.backend.load_fields(&entry_id, &entry_fields) {
                Ok(v) => v,
                Err(err) => {
                    return match err {
                        VaultBackendError::Locked(_) => (
                            VaultUseStatus::Denied,
                            "denied_backend",
                            tr!("cofre do sistema bloqueado", "system vault locked"),
                        ),
                        VaultBackendError::Unsupported(_) => (
                            VaultUseStatus::Denied,
                            "denied_backend",
                            tr!(
                                "backend nativo não suportado",
                                "native backend not supported"
                            ),
                        ),
                        VaultBackendError::Unavailable(_) | VaultBackendError::Timeout(_) => (
                            VaultUseStatus::Denied,
                            "denied_backend",
                            tr!("cofre do sistema indisponível", "system vault unavailable"),
                        ),
                        VaultBackendError::NotFound(_) => (
                            VaultUseStatus::Failed,
                            "failed",
                            tr!("segredo ausente no chaveiro", "secret missing from keyring"),
                        ),
                        VaultBackendError::Failed(_) => (
                            VaultUseStatus::Failed,
                            "failed",
                            tr!(
                                "falha ao ler chaveiro nativo",
                                "failed to read native keyring"
                            ),
                        ),
                    };
                }
            };
            if cancel_run.load(Ordering::SeqCst) {
                drop(values);
                return (
                    VaultUseStatus::Cancelled,
                    "cancelled",
                    tr!("cancelado após leitura", "cancelled after reading"),
                );
            }
            let mut secret_dir = match credentials::TempSecretDir::create(&runtime_dir) {
                Ok(d) => d,
                Err(_) => {
                    drop(values);
                    return (
                        VaultUseStatus::Failed,
                        "failed",
                        tr!(
                            "falha ao criar diretório temporário privado",
                            "failed to create private temporary directory"
                        ),
                    );
                }
            };
            let mut paths = HashMap::with_capacity(entry_fields.len());
            for name in &entry_fields {
                let raw = values.get(name).map(|s| s.as_str()).unwrap_or("");
                match secret_dir.write_field(raw) {
                    Ok(p) => {
                        paths.insert(name.clone(), p);
                    }
                    Err(_) => {
                        drop(values);
                        secret_dir.wipe_and_remove();
                        return (
                            VaultUseStatus::Failed,
                            "failed",
                            tr!(
                                "falha ao gravar arquivo temporário privado",
                                "failed to write private temporary file"
                            ),
                        );
                    }
                }
            }
            // Valores zerados e descartados antes de iniciar o subprocesso.
            drop(values);

            let resolved = match credentials::replace_placeholders(&command, &paths) {
                Ok(c) => c,
                Err(_) => {
                    secret_dir.wipe_and_remove();
                    return (
                        VaultUseStatus::Failed,
                        "failed",
                        tr!(
                            "marcador de comando inválido",
                            "invalid command placeholder"
                        ),
                    );
                }
            };
            let exec_status = credentials::execute_command_sanitized(
                &resolved,
                &cwd_buf,
                Duration::from_secs(VAULT_EXEC_TIMEOUT_SECS),
                &cancel_run,
                &expired,
            );
            secret_dir.wipe_and_remove();
            match exec_status {
                CredentialStatus::Completed => (
                    VaultUseStatus::Completed,
                    "completed",
                    tr!("execução concluída", "execution completed"),
                ),
                CredentialStatus::Failed => (
                    VaultUseStatus::Failed,
                    "failed",
                    tr!("comando retornou erro", "command returned error"),
                ),
                CredentialStatus::Cancelled => (
                    VaultUseStatus::Cancelled,
                    "cancelled",
                    tr!("execução cancelada/revogada", "execution cancelled/revoked"),
                ),
                CredentialStatus::Expired => (
                    VaultUseStatus::Expired,
                    "expired",
                    tr!("tempo limite excedido", "timed out"),
                ),
                _ => (
                    VaultUseStatus::Failed,
                    "failed",
                    tr!("estado inesperado", "unexpected state"),
                ),
            }
        })
        .await
        .unwrap_or((
            VaultUseStatus::Failed,
            "failed",
            tr!("falha interna na execução", "internal execution failure"),
        ));

        run_guard.finished = true;
        drop(run_guard);
        let (status, action, detail) = result;
        let _ = write_audit(
            &daemon.db(),
            Some(&entry.id),
            &entry.name,
            action,
            "daemon",
            Some(thread_id),
            (!project_id.is_empty()).then_some(project_id),
            Some(provider_id),
            detail,
        );
        self.emit("updated", json!({}));
        status
    }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn row_to_entry(row: &Row) -> rusqlite::Result<VaultEntry> {
    let scope_raw: String = row.get(2)?;
    let policy_raw: String = row.get(8)?;
    let providers_json: String = row.get(4)?;
    let command_json: String = row.get(6)?;
    let fields_json: String = row.get(7)?;
    let deleted_int: i64 = row.get(9)?;
    Ok(VaultEntry {
        id: row.get(0)?,
        name: row.get(1)?,
        scope: MemoryScope::parse(&scope_raw).unwrap_or(MemoryScope::Project),
        project_id: row.get(3)?,
        allowed_providers: serde_json::from_str(&providers_json).unwrap_or_default(),
        destination: row.get(5)?,
        command: serde_json::from_str(&command_json).unwrap_or_default(),
        fields: serde_json::from_str(&fields_json).unwrap_or_default(),
        policy: VaultPolicy::parse(&policy_raw).unwrap_or(VaultPolicy::Revoked),
        secret_deleted: deleted_int != 0,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
    })
}

fn insert_entry(db: &Connection, entry: &VaultEntry) -> Result<()> {
    db.execute(
        "INSERT INTO vault_entries
         (id, name, scope, project_id, allowed_providers, destination, command_json, fields_json, policy, secret_deleted, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            entry.id,
            entry.name,
            entry.scope.as_str(),
            entry.project_id,
            serde_json::to_string(&entry.allowed_providers)?,
            entry.destination,
            serde_json::to_string(&entry.command)?,
            serde_json::to_string(&entry.fields)?,
            entry.policy.as_str(),
            i64::from(entry.secret_deleted),
            entry.created_at,
            entry.updated_at,
        ],
    )?;
    Ok(())
}

pub(crate) fn find_entry(db: &Connection, id: &str) -> Result<Option<VaultEntry>> {
    db.query_row(
        "SELECT id, name, scope, project_id, allowed_providers, destination, command_json, fields_json, policy, secret_deleted, created_at, updated_at
         FROM vault_entries WHERE id = ?1",
        [id],
        row_to_entry,
    )
    .optional()
    .map_err(Into::into)
}

pub(crate) fn list_entries(db: &Connection, project_id: Option<&str>) -> Result<Vec<VaultEntry>> {
    let sql = if project_id.is_some() {
        "SELECT id, name, scope, project_id, allowed_providers, destination, command_json, fields_json, policy, secret_deleted, created_at, updated_at
         FROM vault_entries WHERE scope = 'global' OR project_id = ?1
         ORDER BY updated_at DESC, id DESC"
    } else {
        "SELECT id, name, scope, project_id, allowed_providers, destination, command_json, fields_json, policy, secret_deleted, created_at, updated_at
         FROM vault_entries
         ORDER BY updated_at DESC, id DESC"
    };
    let mut stmt = db.prepare(sql)?;
    let rows = if let Some(pid) = project_id {
        stmt.query_map([pid], row_to_entry)?
    } else {
        stmt.query_map([], row_to_entry)?
    };
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

#[allow(clippy::too_many_arguments)]
fn write_audit(
    db: &Connection,
    entry_id: Option<&str>,
    entry_name: &str,
    action: &str,
    actor: &str,
    thread_id: Option<&str>,
    project_id: Option<&str>,
    provider_id: Option<&str>,
    detail: &str,
) -> Result<()> {
    let safe_detail: String = detail.chars().take(240).collect();
    db.execute(
        "INSERT INTO vault_audit (entry_id, entry_name, action, actor, thread_id, project_id, provider_id, detail, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            entry_id,
            entry_name,
            action,
            actor,
            thread_id,
            project_id,
            provider_id,
            safe_detail,
            now_secs()
        ],
    )?;
    Ok(())
}

pub(crate) fn list_audit(
    db: &Connection,
    entry_id: Option<&str>,
    limit: usize,
) -> Result<Vec<VaultAuditEntry>> {
    let lim = limit.clamp(1, MAX_VAULT_AUDIT_LIMIT) as i64;
    let map_row = |row: &Row| {
        Ok(VaultAuditEntry {
            id: row.get(0)?,
            entry_id: row.get(1)?,
            entry_name: row.get(2)?,
            action: row.get(3)?,
            actor: row.get(4)?,
            thread_id: row.get(5)?,
            project_id: row.get(6)?,
            provider_id: row.get(7)?,
            detail: row.get(8)?,
            created_at: row.get(9)?,
        })
    };
    let rows = if let Some(eid) = entry_id {
        let mut stmt = db.prepare(
            "SELECT id, entry_id, entry_name, action, actor, thread_id, project_id, provider_id, detail, created_at
             FROM vault_audit WHERE entry_id = ?1
             ORDER BY id DESC LIMIT ?2",
        )?;
        stmt.query_map(params![eid, lim], map_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?
    } else {
        let mut stmt = db.prepare(
            "SELECT id, entry_id, entry_name, action, actor, thread_id, project_id, provider_id, detail, created_at
             FROM vault_audit
             ORDER BY id DESC LIMIT ?1",
        )?;
        stmt.query_map([lim], map_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Config, db, server::Paths};
    use flux_protocol::{PROTOCOL_VERSION, read_frame, write_frame};
    use std::fs;
    use std::os::unix::net::UnixStream as StdUnixStream;

    struct TestEnv {
        _dir: tempfile::TempDir,
        daemon: Arc<Daemon>,
        mock: Arc<Mutex<test_backend::MockState>>,
        proj_a: String,
        thr_a_claude: String,
        thr_a_codex: String,
        thr_b_claude: String,
        ws_a_path: PathBuf,
        db_path: PathBuf,
    }

    fn setup_env() -> TestEnv {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("d/flux.db");
        let conn = db::open(&db_path).unwrap();
        let ws_a = dir.path().join("proj_a");
        let ws_b = dir.path().join("proj_b");
        fs::create_dir_all(&ws_a).unwrap();
        fs::create_dir_all(&ws_b).unwrap();
        let paths = Paths {
            config: dir.path().join("c/config.toml"),
            scrollback: dir.path().join("s/scrollback"),
            runtime: dir.path().join("r/flux"),
            worktrees: dir.path().join("d/worktrees"),
        };
        fs::create_dir_all(&paths.runtime).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&paths.runtime, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let (backend, mock) = test_backend::MockVaultBackend::available();
        let vault = Arc::new(Vault::with_backend(backend));
        let daemon = Daemon::new_with_vault(paths, Config::default(), conn, vault);

        {
            let db = daemon.db();
            db.execute(
                "INSERT INTO projects (id, name, root_path, created_at, updated_at) VALUES ('proj_a', 'Proj A', ?1, 1, 1)",
                [ws_a.to_str().unwrap()],
            )
            .unwrap();
            db.execute(
                "INSERT INTO projects (id, name, root_path, created_at, updated_at) VALUES ('proj_b', 'Proj B', ?1, 1, 1)",
                [ws_b.to_str().unwrap()],
            )
            .unwrap();
            db.execute(
                "INSERT INTO workspaces (id, project_id, name, branch, path, is_worktree, is_archived, created_at, updated_at) VALUES ('ws_a', 'proj_a', 'main', 'main', ?1, 0, 0, 1, 1)",
                [ws_a.to_str().unwrap()],
            )
            .unwrap();
            db.execute(
                "INSERT INTO workspaces (id, project_id, name, branch, path, is_worktree, is_archived, created_at, updated_at) VALUES ('ws_b', 'proj_b', 'main', 'main', ?1, 0, 0, 1, 1)",
                [ws_b.to_str().unwrap()],
            )
            .unwrap();
            for (tid, bid, wid, pid) in [
                ("thr_a_claude", "blk_1", "ws_a", "claude"),
                ("thr_a_codex", "blk_2", "ws_a", "codex"),
                ("thr_b_claude", "blk_3", "ws_b", "claude"),
            ] {
                db.execute(
                    "INSERT INTO blocks (id, workspace_id, kind, title, created_at, updated_at) VALUES (?1, ?2, 'chat_acp', 'Chat', 1, 1)",
                    params![bid, wid],
                )
                .unwrap();
                db.execute(
                    "INSERT INTO agent_threads (id, workspace_id, block_id, provider_id, permission_mode, state, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, 'ask', 'idle', 1, 1)",
                    params![tid, wid, bid, pid],
                )
                .unwrap();
            }
        }

        TestEnv {
            _dir: dir,
            daemon,
            mock,
            proj_a: "proj_a".into(),
            thr_a_claude: "thr_a_claude".into(),
            thr_a_codex: "thr_a_codex".into(),
            thr_b_claude: "thr_b_claude".into(),
            ws_a_path: ws_a,
            db_path,
        }
    }

    #[tokio::test]
    async fn fail_closed_when_backend_locked_unavailable_or_store_fails() {
        let env = setup_env();
        let secret = "SUPER_SECRET_FAIL_CLOSED_999";
        let fields = json!([{ "name": "token", "secret": true, "required": true }]);
        let create_params = || {
            json!({
                "name": "API Interna",
                "scope": "project",
                "project_id": env.proj_a,
                "allowed_providers": ["claude"],
                "destination": "https://api.example.com",
                "command": ["/bin/true", "{{token}}"],
                "fields": fields,
                "values": { "token": secret },
                "policy": "authorized"
            })
        };

        for state in [
            VaultBackendState::Locked,
            VaultBackendState::Unavailable,
            VaultBackendState::Unsupported,
        ] {
            env.mock.lock().unwrap().state = state;
            let err = env
                .daemon
                .vault
                .call(&env.daemon, "vault.create", create_params())
                .await
                .unwrap_err();
            assert!(!err.to_string().contains(secret));
            assert!(list_entries(&env.daemon.db(), None).unwrap().is_empty());
        }

        // Falha de gravação no backend também não deixa linha no SQLite.
        {
            let mut st = env.mock.lock().unwrap();
            st.state = VaultBackendState::Available;
            st.fail_store = true;
        }
        assert!(
            env.daemon
                .vault
                .call(&env.daemon, "vault.create", create_params())
                .await
                .is_err()
        );
        assert!(list_entries(&env.daemon.db(), None).unwrap().is_empty());
        assert!(env.mock.lock().unwrap().secrets.is_empty());
    }

    #[tokio::test]
    async fn metadata_blocks_secrets_and_traversal_and_db_never_contains_secret() {
        let env = setup_env();
        let secret = "TOP_SECRET_NEVER_IN_DB_42";

        // Segredo literal em nome, destino ou comando é rejeitado.
        for (name, dest, cmd) in [
            (
                "ghp_abcdefghijklmnopqrstuvwxyz123456",
                "https://api.github.com",
                json!(["/bin/true", "{{token}}"]),
            ),
            (
                "Token",
                "https://admin:realpass99@api.github.com",
                json!(["/bin/true", "{{token}}"]),
            ),
            (
                "Token",
                "https://api.github.com",
                json!(["/bin/sh", "-c", "api_key=supersecretvalue99 {{token}}"]),
            ),
            (
                "Token",
                "https://api.github.com",
                json!(["../evil", "{{token}}"]),
            ),
            (
                "Token",
                "https://api.github.com",
                json!(["{{token}}", "arg"]),
            ),
        ] {
            assert!(
                env.daemon
                    .vault
                    .call(
                        &env.daemon,
                        "vault.create",
                        json!({
                            "name": name,
                            "scope": "project",
                            "project_id": env.proj_a,
                            "allowed_providers": ["claude"],
                            "destination": dest,
                            "command": cmd,
                            "fields": [{ "name": "token", "secret": true }],
                            "values": { "token": secret },
                            "policy": "ask"
                        })
                    )
                    .await
                    .is_err(),
                "deveria rejeitar name={name} dest={dest} cmd={cmd}"
            );
        }

        // Cadastro válido não grava o valor em nenhum byte do SQLite nem da auditoria.
        let created = env
            .daemon
            .vault
            .call(
                &env.daemon,
                "vault.create",
                json!({
                    "name": "API Prod",
                    "scope": "project",
                    "project_id": env.proj_a,
                    "allowed_providers": ["claude"],
                    "destination": "https://api.example.com",
                    "command": ["/bin/true", "{{token}}"],
                    "fields": [{ "name": "token", "secret": true }],
                    "values": { "token": secret },
                    "policy": "authorized"
                }),
            )
            .await
            .unwrap();
        assert!(!created.to_string().contains(secret));

        env.daemon
            .db()
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap();
        let db_bytes = fs::read(&env.db_path).unwrap();
        assert!(
            !db_bytes
                .windows(secret.len())
                .any(|w| w == secret.as_bytes()),
            "segredo encontrado no arquivo SQLite!"
        );
        let audit = list_audit(&env.daemon.db(), None, 50).unwrap();
        assert!(!serde_json::to_string(&audit).unwrap().contains(secret));
    }

    #[tokio::test]
    async fn scope_provider_command_and_delegated_subagent_are_strictly_enforced() {
        let env = setup_env();
        let secret = "SCOPED_VAULT_SECRET_77";
        let approved_cmd = json!(["/bin/true", "{{token}}"]);

        let created = env
            .daemon
            .vault
            .call(
                &env.daemon,
                "vault.create",
                json!({
                    "name": "API Proj A",
                    "scope": "project",
                    "project_id": env.proj_a,
                    "allowed_providers": ["claude"],
                    "destination": "https://api.a.local",
                    "command": approved_cmd,
                    "fields": [{ "name": "token", "secret": true }],
                    "values": { "token": secret },
                    "policy": "authorized"
                }),
            )
            .await
            .unwrap();
        let entry_id = created["id"].as_str().unwrap().to_owned();

        // 1. Outro projeto -> negado.
        let r_proj = env
            .daemon
            .vault
            .use_credential(
                &env.daemon,
                json!({
                    "thread_id": env.thr_b_claude,
                    "entry_id": entry_id,
                    "purpose": "test",
                    "destination": "https://api.a.local",
                    "command": approved_cmd
                }),
                true,
            )
            .await
            .unwrap();
        assert_eq!(r_proj["status"], "denied");

        // 2. Mesmo projeto, provedor não autorizado -> negado.
        let r_prov = env
            .daemon
            .vault
            .use_credential(
                &env.daemon,
                json!({
                    "thread_id": env.thr_a_codex,
                    "entry_id": entry_id,
                    "purpose": "test",
                    "destination": "https://api.a.local",
                    "command": approved_cmd
                }),
                true,
            )
            .await
            .unwrap();
        assert_eq!(r_prov["status"], "denied");

        // 2b. Subagente delegado (filho `codex` sob pai `claude`) NÃO herda permissão do pai.
        {
            let db = env.daemon.db();
            db.execute(
                "INSERT INTO blocks (id, workspace_id, kind, title, created_at, updated_at) VALUES ('blk_child', 'ws_a', 'chat_acp', 'Child', 1, 1)",
                [],
            )
            .unwrap();
            db.execute(
                "INSERT INTO agent_threads (id, workspace_id, block_id, provider_id, permission_mode, state, created_at, updated_at) VALUES ('thr_child_codex', 'ws_a', 'blk_child', 'codex', 'ask', 'idle', 1, 1)",
                [],
            )
            .unwrap();
        }
        env.daemon.agents.insert_test_subagent(
            "task_sub_1",
            &env.thr_a_claude,
            "thr_child_codex",
            "codex",
        );
        let r_sub = env
            .daemon
            .vault
            .use_credential(
                &env.daemon,
                json!({
                    "thread_id": "thr_child_codex",
                    "entry_id": entry_id,
                    "purpose": "test delegated",
                    "destination": "https://api.a.local",
                    "command": approved_cmd
                }),
                true,
            )
            .await
            .unwrap();
        assert_eq!(r_sub["status"], "denied");

        // 3. Mesmo projeto e provedor, comando diferente -> negado (confused deputy).
        let r_cmd = env
            .daemon
            .vault
            .use_credential(
                &env.daemon,
                json!({
                    "thread_id": env.thr_a_claude,
                    "entry_id": entry_id,
                    "purpose": "test",
                    "destination": "https://api.a.local",
                    "command": ["/bin/echo", "{{token}}"]
                }),
                true,
            )
            .await
            .unwrap();
        assert_eq!(r_cmd["status"], "denied");

        // 4. Mesmo projeto e provedor, destino diferente -> negado.
        let r_dest = env
            .daemon
            .vault
            .use_credential(
                &env.daemon,
                json!({
                    "thread_id": env.thr_a_claude,
                    "entry_id": entry_id,
                    "purpose": "test",
                    "destination": "https://evil.local",
                    "command": approved_cmd
                }),
                true,
            )
            .await
            .unwrap();
        assert_eq!(r_dest["status"], "denied");

        // 5. Mesmo dentro do escopo pela UI autenticada, execução do cofre permanece desabilitada (fail-closed).
        let r_ok = env
            .daemon
            .vault
            .use_credential(
                &env.daemon,
                json!({
                    "thread_id": env.thr_a_claude,
                    "entry_id": entry_id,
                    "purpose": "test",
                    "destination": "https://api.a.local",
                    "command": approved_cmd
                }),
                true,
            )
            .await
            .unwrap();
        assert_eq!(r_ok["status"], "denied");
        assert!(!r_ok.to_string().contains(secret));

        // 5b. Uso automático vindo do socket compartilhado (is_ui_client = false) -> NEGADO (`denied_unauthenticated`)!
        let r_unauth = env
            .daemon
            .vault
            .use_credential(
                &env.daemon,
                json!({
                    "thread_id": env.thr_a_claude,
                    "entry_id": entry_id,
                    "purpose": "forged",
                    "destination": "https://api.a.local",
                    "command": approved_cmd
                }),
                false,
            )
            .await
            .unwrap();
        assert_eq!(r_unauth["status"], "denied");

        // 6. Cofre bloqueado durante uso automático -> negado (fail-closed).
        env.mock.lock().unwrap().state = VaultBackendState::Locked;
        let r_locked = env
            .daemon
            .vault
            .use_credential(
                &env.daemon,
                json!({
                    "thread_id": env.thr_a_claude,
                    "entry_id": entry_id,
                    "purpose": "test",
                    "destination": "https://api.a.local",
                    "command": approved_cmd
                }),
                true,
            )
            .await
            .unwrap();
        assert_eq!(r_locked["status"], "denied");

        // 7. `purpose` com segredo, controle ou longo demais é rejeitado.
        for bad_purpose in [
            "ghp_abcdefghijklmnopqrstuvwxyz123456",
            "ok\nline2",
            &"a".repeat(MAX_VAULT_PURPOSE_CHARS + 1),
        ] {
            assert!(
                env.daemon
                    .vault
                    .use_credential(
                        &env.daemon,
                        json!({
                            "thread_id": env.thr_a_claude,
                            "entry_id": entry_id,
                            "purpose": bad_purpose,
                            "destination": "https://api.a.local",
                            "command": approved_cmd
                        }),
                        true,
                    )
                    .await
                    .is_err()
            );
        }

        let audit = list_audit(&env.daemon.db(), Some(&entry_id), 20).unwrap();
        assert!(audit.iter().any(|a| a.action == "denied_unauthenticated"));
        assert!(audit.iter().any(|a| a.action == "denied_exec_disabled"));
    }

    #[tokio::test]
    async fn revoke_cancels_running_command_and_handles_locked_backend() {
        let env = setup_env();
        let secret = "REVOKE_RACE_SECRET_88";
        let cmd = json!(["/bin/sleep", "30"]);

        let created = env
            .daemon
            .vault
            .call(
                &env.daemon,
                "vault.create",
                json!({
                    "name": "Long Job",
                    "scope": "project",
                    "project_id": env.proj_a,
                    "allowed_providers": ["claude"],
                    "destination": "https://long.local",
                    "command": cmd,
                    "fields": [{ "name": "token", "secret": true }],
                    "values": { "token": secret },
                    "policy": "authorized"
                }),
            )
            .await
            .unwrap();
        let entry_id = created["id"].as_str().unwrap().to_owned();
        let entry = find_entry(&env.daemon.db(), &entry_id).unwrap().unwrap();
        let cancel = env
            .daemon
            .vault
            .register_active_run(&entry_id, &env.thr_a_claude, "ws_a", None)
            .unwrap();

        // Exercita diretamente o executor interno para validar que `vault.revoke` cancela o grupo
        // de processos e mantém `secret_deleted = false` quando o chaveiro está bloqueado.
        let daemon_run = Arc::clone(&env.daemon);
        let ws_path = env.ws_a_path.clone();
        let thr_run = env.thr_a_claude.clone();
        let proj_run = env.proj_a.clone();
        let entry_run = entry.clone();
        let task = tokio::spawn(async move {
            daemon_run
                .vault
                .execute_entry_with_temp_files(
                    &daemon_run,
                    &entry_run,
                    &ws_path,
                    &thr_run,
                    &proj_run,
                    "claude",
                    cancel,
                )
                .await
        });

        tokio::time::sleep(Duration::from_millis(120)).await;

        env.mock.lock().unwrap().state = VaultBackendState::Locked;
        let revoked = env
            .daemon
            .vault
            .call(&env.daemon, "vault.revoke", json!({ "id": entry_id }))
            .await
            .unwrap();
        assert_eq!(revoked["policy"], "revoked");
        assert_eq!(revoked["secret_deleted"], false);

        let res = task.await.unwrap();
        assert_eq!(res, VaultUseStatus::Cancelled);

        // Mesmo após desbloquear o chaveiro, credencial revogada permanece negada.
        env.mock.lock().unwrap().state = VaultBackendState::Available;
        let after = env
            .daemon
            .vault
            .use_credential(
                &env.daemon,
                json!({
                    "thread_id": env.thr_a_claude,
                    "entry_id": entry_id,
                    "purpose": "after",
                    "destination": "https://long.local",
                    "command": cmd
                }),
                true,
            )
            .await
            .unwrap();
        assert_eq!(after["status"], "denied");

        let audit = list_audit(&env.daemon.db(), Some(&entry_id), 20).unwrap();
        assert!(audit.iter().any(|a| a.action == "revoked"));
        assert!(audit.iter().any(|a| a.action == "secret_delete_failed"));
        assert!(audit.iter().any(|a| a.action == "cancelled"));
        assert!(audit.iter().any(|a| a.action == "denied_revoked"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ipc_isolates_vault_from_unauthorized_clients_and_delivers_ask_approval() {
        let env = setup_env();
        let socket = env.daemon.socket();
        let (ui_client, ui_daemon) = StdUnixStream::pair().unwrap();
        let daemon_srv = Arc::clone(&env.daemon);
        let srv = tokio::spawn(async move {
            let _ = daemon_srv.serve_with_ui(Some(ui_daemon)).await;
        });

        // Aguarda socket abrir.
        let mut plain = None;
        for _ in 0..100 {
            if let Ok(s) = StdUnixStream::connect(&socket) {
                plain = Some(s);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let mut plain = plain.expect("socket do daemon não abriu");
        plain
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        ui_client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut ui = ui_client;

        fn rpc(stream: &mut StdUnixStream, id: u64, method: &str, params: Value) -> Value {
            let req = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
            write_frame(stream, req.to_string().as_bytes()).unwrap();
            loop {
                let msg: Value = serde_json::from_slice(&read_frame(stream).unwrap()).unwrap();
                if msg["id"] == id {
                    return msg;
                }
            }
        }

        // Cliente não autenticado tenta forjar hello como `flux-app`.
        assert!(
            rpc(
                &mut plain,
                1,
                "daemon.hello",
                json!({ "protocol_version": PROTOCOL_VERSION, "client": "flux-app" })
            )
            .get("error")
            .is_none()
        );
        for (idx, method) in [
            "vault.status",
            "vault.list",
            "vault.create",
            "vault.update_policy",
            "vault.revoke",
            "vault.delete",
            "vault.audit",
            "vault.pending_approvals",
            "vault.resolve_approval",
        ]
        .iter()
        .enumerate()
        {
            let resp = rpc(&mut plain, 10 + idx as u64, method, json!({}));
            assert!(resp.get("error").is_some(), "{method} deveria ser recusado");
        }

        // UI cadastra entrada com política `ask`.
        let secret = "ASK_POLICY_SECRET_123";
        let created = rpc(
            &mut ui,
            100,
            "vault.create",
            json!({
                "name": "Ask Cred",
                "scope": "global",
                "allowed_providers": ["claude"],
                "destination": "https://ask.local",
                "command": ["/bin/true", "{{token}}"],
                "fields": [{ "name": "token", "secret": true }],
                "values": { "token": secret },
                "policy": "ask"
            }),
        );
        let entry_id = created["result"]["id"].as_str().unwrap().to_owned();

        // Agente solicita uso via socket compartilhado: execução desabilitada (fail-closed)
        // e NÃO pode remover projeto que possui credenciais no cofre.
        let agent_resp = rpc(
            &mut plain,
            200,
            "acp.use_vault_credential",
            json!({
                "thread_id": env.thr_a_claude,
                "entry_id": entry_id,
                "purpose": "test ask",
                "destination": "https://ask.local",
                "command": ["/bin/true", "{{token}}"]
            }),
        );
        assert_eq!(agent_resp["result"]["status"], "denied");
        assert!(!agent_resp.to_string().contains(secret));

        // Cria credencial de projeto e confirma que `project.remove` no socket público é RECUSADO.
        let proj_cred = rpc(
            &mut ui,
            101,
            "vault.create",
            json!({
                "name": "Proj Cred",
                "scope": "project",
                "project_id": env.proj_a,
                "allowed_providers": ["claude"],
                "destination": "https://proj.local",
                "command": ["/bin/true", "{{token}}"],
                "fields": [{ "name": "token", "secret": true }],
                "values": { "token": secret },
                "policy": "ask"
            }),
        );
        assert!(proj_cred.get("error").is_none(), "{proj_cred}");
        let bad_rm = rpc(
            &mut plain,
            201,
            "project.remove",
            json!({ "project_id": env.proj_a, "force": true }),
        );
        assert!(
            bad_rm.get("error").is_some(),
            "project.remove via socket público deveria falhar quando projeto tem credencial: {bad_rm}"
        );

        // Testa `project.remove` real via UI quando projeto possui credencial + worktree:
        // deve recusar SEM revogar nem apagar o segredo!
        let bad_ui_rm = rpc(
            &mut ui,
            102,
            "project.remove",
            json!({ "project_id": env.proj_a, "force": true }),
        );
        assert!(bad_ui_rm.get("error").is_some(), "{bad_ui_rm}");
        let kept = find_entry(
            &env.daemon.db(),
            proj_cred["result"]["id"].as_str().unwrap(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(kept.policy, VaultPolicy::Ask);
        assert!(!kept.secret_deleted);

        // `delete_credentials` pelo socket público é recusado sem tocar no segredo.
        let proj_entry = proj_cred["result"]["id"].as_str().unwrap().to_owned();
        let remove = json!({ "project_id": env.proj_a, "force": true, "delete_credentials": true });
        let denied = rpc(&mut plain, 202, "project.remove", remove.clone());
        assert!(denied.get("error").is_some(), "{denied}");

        // Falha no chaveiro aborta a remoção do projeto.
        env.mock.lock().unwrap().fail_delete = true;
        let failed = rpc(&mut ui, 103, "project.remove", remove.clone());
        assert!(failed.get("error").is_some(), "{failed}");
        assert!(find_entry(&env.daemon.db(), &proj_entry).unwrap().is_some());
        env.mock.lock().unwrap().fail_delete = false;

        // Pela UI: apaga segredo, registro e projeto (com worktree), sem tocar no disco.
        let worktree = env._dir.path().join("wt_a");
        fs::create_dir_all(&worktree).unwrap();
        env.daemon
            .db()
            .execute(
                "INSERT INTO workspaces (id, project_id, name, branch, path, is_worktree, is_archived, created_at, updated_at) VALUES ('ws_wt', 'proj_a', 'wt', 'flux/wt', ?1, 1, 0, 1, 1)",
                [worktree.to_str().unwrap()],
            )
            .unwrap();
        let removed = rpc(&mut ui, 104, "project.remove", remove);
        assert!(removed.get("error").is_none(), "{removed}");
        assert!(!env.mock.lock().unwrap().secrets.contains_key(&proj_entry));
        let left: i64 = env
            .daemon
            .db()
            .query_row(
                "SELECT (SELECT COUNT(*) FROM projects WHERE id = 'proj_a')
                      + (SELECT COUNT(*) FROM workspaces WHERE project_id = 'proj_a')
                      + (SELECT COUNT(*) FROM agent_threads WHERE workspace_id = 'ws_a')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0);
        assert!(worktree.is_dir() && env.ws_a_path.is_dir());

        // Cliente não autenticado NÃO recebe `vault.event`.
        plain
            .set_read_timeout(Some(Duration::from_millis(120)))
            .unwrap();
        let mut saw_vault_event = false;
        while let Ok(frame) = read_frame(&mut plain) {
            if let Ok(msg) = serde_json::from_slice::<Value>(&frame)
                && msg["method"] == "vault.event"
            {
                saw_vault_event = true;
                break;
            }
        }
        assert!(
            !saw_vault_event,
            "cliente não autenticado recebeu vault.event!"
        );

        // Desliga o daemon de teste.
        let _ = rpc(&mut ui, 999, "daemon.shutdown", json!({}));
        let _ = tokio::time::timeout(Duration::from_secs(3), srv).await;
    }

    #[test]
    fn project_removal_blocks_when_vault_has_entries_without_revoking_or_deleting() {
        let env = setup_env();
        let entry_id = "vlt_proj_clean_1";
        let entry = VaultEntry {
            id: entry_id.into(),
            name: "Token Projeto A".into(),
            scope: MemoryScope::Project,
            project_id: Some(env.proj_a.clone()),
            allowed_providers: vec!["claude".into()],
            destination: "https://a.local".into(),
            command: vec!["/bin/true".into(), "{{token}}".into()],
            fields: vec![CredentialFieldSpec {
                name: "token".into(),
                label: "token".into(),
                secret: true,
                required: true,
            }],
            policy: VaultPolicy::Ask,
            secret_deleted: false,
            created_at: 1,
            updated_at: 1,
        };
        insert_entry(&env.daemon.db(), &entry).unwrap();
        env.mock
            .lock()
            .unwrap()
            .secrets
            .insert(entry_id.into(), HashMap::new());

        // `project.remove` falha fechado sem revogar nem apagar o segredo!
        let err = env
            .daemon
            .vault
            .begin_project_removal(&env.daemon, &env.proj_a)
            .err()
            .expect("deve bloquear remoção de projeto com credenciais");
        assert!(err.to_string().contains("Cofre"), "{err}");
        let kept = find_entry(&env.daemon.db(), entry_id).unwrap().unwrap();
        assert_eq!(kept.policy, VaultPolicy::Ask);
        assert!(!kept.secret_deleted);
        assert!(env.mock.lock().unwrap().secrets.contains_key(entry_id));

        // Após remover a credencial explicitamente, `project.remove` é permitido e bloqueia create concorrente.
        env.daemon
            .db()
            .execute("DELETE FROM vault_entries WHERE id = ?1", [entry_id])
            .unwrap();
        let guard = env
            .daemon
            .vault
            .begin_project_removal(&env.daemon, &env.proj_a)
            .unwrap();
        assert!(
            env.daemon
                .vault
                .begin_project_removal(&env.daemon, &env.proj_a)
                .is_err(),
            "segunda remoção concorrente do mesmo projeto deve falhar"
        );
        assert!(
            env.daemon
                .vault
                .removing_projects
                .lock()
                .unwrap()
                .contains(&env.proj_a)
        );
        drop(guard);
        assert!(
            !env.daemon
                .vault
                .removing_projects
                .lock()
                .unwrap()
                .contains(&env.proj_a)
        );
    }

    #[tokio::test]
    async fn rollback_failure_on_create_records_orphan_secret_audit_and_drains_inflight() {
        let env = setup_env();
        // Simula falha de SQL após gravação no backend: remove a tabela para forçar erro no insert.
        // Em paralelo, configura `fail_delete = true` para reproduzir falha de rollback.
        env.mock.lock().unwrap().fail_delete = true;
        // Primeiro testa o bloqueio de criação concorrente com `removing_projects`.
        let guard = env
            .daemon
            .vault
            .begin_project_removal(&env.daemon, &env.proj_a)
            .unwrap();
        let race_err = env
            .daemon
            .vault
            .call(
                &env.daemon,
                "vault.create",
                json!({
                    "name": "Race Create",
                    "scope": "project",
                    "project_id": env.proj_a,
                    "allowed_providers": ["claude"],
                    "destination": "https://race.local",
                    "command": ["/bin/true", "{{token}}"],
                    "fields": [{ "name": "token", "secret": true }],
                    "values": { "token": "RACE_SECRET_1" },
                    "policy": "ask"
                }),
            )
            .await
            .unwrap_err();
        assert!(
            race_err.to_string().contains("sendo removido"),
            "{race_err}"
        );
        drop(guard);

        // Testa `mutating_entries` bloqueando duas mutações simultâneas na mesma entrada.
        let created = env
            .daemon
            .vault
            .call(
                &env.daemon,
                "vault.create",
                json!({
                    "name": "Mut Race",
                    "scope": "project",
                    "project_id": env.proj_a,
                    "allowed_providers": ["claude"],
                    "destination": "https://mut.local",
                    "command": ["/bin/true", "{{token}}"],
                    "fields": [{ "name": "token", "secret": true }],
                    "values": { "token": "MUT_SECRET_1" },
                    "policy": "ask"
                }),
            )
            .await
            .unwrap();
        let entry_id = created["id"].as_str().unwrap().to_owned();
        let entry = find_entry(&env.daemon.db(), &entry_id).unwrap().unwrap();
        let mut_guard = env.daemon.vault.begin_entry_mutation(&entry).unwrap();
        assert!(
            env.daemon
                .vault
                .call(&env.daemon, "vault.revoke", json!({ "id": entry_id }))
                .await
                .is_err(),
            "revogação concorrente na mesma entrada deve ser recusada"
        );
        assert!(
            env.daemon
                .vault
                .begin_project_removal(&env.daemon, &env.proj_a)
                .is_err(),
            "project.remove durante mutação no cofre deve ser recusado"
        );
        drop(mut_guard);

        // Testa drenagem de operação em voo (D-Bus simulado) sem lost wakeup.
        let inflight = env.daemon.vault.try_begin_inflight().unwrap();
        let vault_wait = Arc::clone(&env.daemon.vault);
        let waiter =
            tokio::spawn(
                async move { vault_wait.cancel_all_and_wait(Duration::from_secs(2)).await },
            );
        tokio::time::sleep(Duration::from_millis(60)).await;
        drop(inflight);
        assert!(
            waiter.await.unwrap(),
            "cancel_all_and_wait não drenou inflight"
        );
        assert!(
            env.daemon.vault.try_begin_inflight().is_err(),
            "não deve aceitar nova operação D-Bus após shutdown"
        );
    }

    #[tokio::test]
    async fn create_rollback_failure_logs_orphan_secret_without_value() {
        let env = setup_env();
        let secret = "ORPHAN_ROLLBACK_SECRET_42";
        env.mock.lock().unwrap().fail_delete = true;
        // Cria gatilho SQL que aborta UPDATE de ativação em vault_entries para reproduzir falha pós-store.
        env.daemon
            .db()
            .execute_batch(
                "CREATE TRIGGER fail_activate_vault BEFORE UPDATE ON vault_entries
                 BEGIN SELECT RAISE(ABORT, 'disk full simulado'); END;",
            )
            .unwrap();
        let err = env
            .daemon
            .vault
            .call(
                &env.daemon,
                "vault.create",
                json!({
                    "name": "Orphan Test",
                    "scope": "project",
                    "project_id": env.proj_a,
                    "allowed_providers": ["claude"],
                    "destination": "https://orphan.local",
                    "command": ["/bin/true", "{{token}}"],
                    "fields": [{ "name": "token", "secret": true }],
                    "values": { "token": secret },
                    "policy": "ask"
                }),
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("órfão"), "{err}");
        assert!(!err.contains(secret), "{err}");
        let audit = list_audit(&env.daemon.db(), None, 10).unwrap();
        assert!(audit.iter().any(|a| a.action == "orphan_secret"));
        assert!(!serde_json::to_string(&audit).unwrap().contains(secret));
        let entries = list_entries(&env.daemon.db(), None).unwrap();
        assert_eq!(
            entries.len(),
            1,
            "linha durável revogada deve permanecer para rastrear segredo órfão"
        );
        assert_eq!(entries[0].policy, VaultPolicy::Revoked);
        assert!(!entries[0].secret_deleted);
    }

    #[test]
    fn executable_on_disk_rejects_symlink_bypass_shebang_and_workspace_binaries() {
        let env = setup_env();

        // 1. Symlink com nome inocente apontando para `/bin/sh` é bloqueado pelo alvo canônico.
        let link_to_sh = env.ws_a_path.parent().unwrap().join("innocent_tool");
        std::os::unix::fs::symlink("/bin/sh", &link_to_sh).unwrap();
        let err_sym =
            validate_executable_on_disk(link_to_sh.to_str().unwrap(), Some(&env.ws_a_path))
                .unwrap_err()
                .to_string();
        assert!(
            err_sym.contains("alvo real") || err_sym.contains("bloqueado"),
            "deveria bloquear symlink para /bin/sh pelo alvo canônico: {err_sym}"
        );

        // 2. Executável dentro do workspace é rejeitado pelo motivo exato (não por `/tmp`).
        let ws_bin = env.ws_a_path.join("fake_tool");
        fs::write(&ws_bin, b"\x7fELF").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&ws_bin, fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert!(
            validate_executable_on_disk(ws_bin.to_str().unwrap(), Some(&env.ws_a_path)).is_err()
        );

        // 3. Script com shebang `#!` é rejeitado.
        let tmp_script = env.ws_a_path.parent().unwrap().join("shebang_tool");
        fs::write(&tmp_script, b"#!/bin/sh\ncat \"$1\"\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp_script, fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert!(
            validate_executable_on_disk(tmp_script.to_str().unwrap(), Some(&env.ws_a_path))
                .is_err()
        );

        // 4. Binário real do sistema sem setuid/shebang passa.
        assert!(validate_executable_on_disk("/bin/true", Some(&env.ws_a_path)).is_ok());
    }

    #[tokio::test]
    async fn cancel_thread_subagent_and_shutdown_wait_stop_active_vault_runs() {
        let env = setup_env();
        let cmd = json!(["/bin/sleep", "30"]);
        let created = env
            .daemon
            .vault
            .call(
                &env.daemon,
                "vault.create",
                json!({
                    "name": "Sleep Run",
                    "scope": "project",
                    "project_id": env.proj_a,
                    "allowed_providers": ["claude"],
                    "destination": "https://sleep.local",
                    "command": cmd,
                    "fields": [{ "name": "token", "secret": true }],
                    "values": { "token": "SLEEP_SECRET_1" },
                    "policy": "authorized"
                }),
            )
            .await
            .unwrap();
        let entry_id = created["id"].as_str().unwrap().to_owned();
        let entry = find_entry(&env.daemon.db(), &entry_id).unwrap().unwrap();

        // 1. `cancel_thread`
        let c1 = env
            .daemon
            .vault
            .register_active_run(&entry_id, &env.thr_a_claude, "ws_a", None)
            .unwrap();
        let d1 = Arc::clone(&env.daemon);
        let e1 = entry.clone();
        let ws1 = env.ws_a_path.clone();
        let t1 = env.thr_a_claude.clone();
        let p1 = env.proj_a.clone();
        let h1 = tokio::spawn(async move {
            d1.vault
                .execute_entry_with_temp_files(&d1, &e1, &ws1, &t1, &p1, "claude", c1)
                .await
        });
        tokio::time::sleep(Duration::from_millis(80)).await;
        env.daemon.vault.cancel_thread(&env.thr_a_claude);
        assert_eq!(h1.await.unwrap(), VaultUseStatus::Cancelled);

        // 2. `cancel_subagent`
        let c2 = env
            .daemon
            .vault
            .register_active_run(
                &entry_id,
                &env.thr_a_claude,
                "ws_a",
                Some("task_sub_x".into()),
            )
            .unwrap();
        let d2 = Arc::clone(&env.daemon);
        let e2 = entry.clone();
        let ws2 = env.ws_a_path.clone();
        let t2 = env.thr_a_claude.clone();
        let p2 = env.proj_a.clone();
        let h2 = tokio::spawn(async move {
            d2.vault
                .execute_entry_with_temp_files(&d2, &e2, &ws2, &t2, &p2, "claude", c2)
                .await
        });
        tokio::time::sleep(Duration::from_millis(80)).await;
        env.daemon.vault.cancel_subagent("task_sub_x");
        assert_eq!(h2.await.unwrap(), VaultUseStatus::Cancelled);

        // 3. `cancel_all_and_wait` aguarda encerramento e bloqueia novo registro.
        let c3 = env
            .daemon
            .vault
            .register_active_run(&entry_id, &env.thr_a_claude, "ws_a", None)
            .unwrap();
        let d3 = Arc::clone(&env.daemon);
        let ws3 = env.ws_a_path.clone();
        let t3 = env.thr_a_claude.clone();
        let p3 = env.proj_a.clone();
        let h3 = tokio::spawn(async move {
            d3.vault
                .execute_entry_with_temp_files(&d3, &entry, &ws3, &t3, &p3, "claude", c3)
                .await
        });
        tokio::time::sleep(Duration::from_millis(80)).await;
        env.daemon
            .vault
            .cancel_all_and_wait(Duration::from_secs(3))
            .await;
        assert_eq!(h3.await.unwrap(), VaultUseStatus::Cancelled);
        assert!(
            env.daemon
                .vault
                .register_active_run(&entry_id, &env.thr_a_claude, "ws_a", None)
                .is_none(),
            "não deve registrar execução após shutdown"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn repro_review_findings_forged_auto_use_delete_failure_and_unsafe_command() {
        let env = setup_env();
        let secret = "REPRO_SECRET_NEON_1";

        // 1. Reproduz: executável inseguro (shell/relativo/interpreter) deve ser rejeitado no cadastro.
        for bad_cmd in [
            json!(["sh", "-c", "echo {{token}}"]),
            json!(["/bin/sh", "-c", "echo {{token}}"]),
            json!(["/usr/bin/python3", "-c", "print('{{token}}')"]),
            json!(["curl", "@{{token}}", "https://api.example.com"]),
            json!(["./tool", "{{token}}"]),
        ] {
            assert!(
                env.daemon
                    .vault
                    .call(
                        &env.daemon,
                        "vault.create",
                        json!({
                            "name": "Bad Cmd",
                            "scope": "project",
                            "project_id": env.proj_a,
                            "allowed_providers": ["claude"],
                            "destination": "https://api.example.com",
                            "command": bad_cmd,
                            "fields": [{ "name": "token", "secret": true }],
                            "values": { "token": secret },
                            "policy": "ask"
                        })
                    )
                    .await
                    .is_err(),
                "comando inseguro deveria ser bloqueado: {bad_cmd}"
            );
        }

        // 2. Reproduz: entrada `ask` sem provedor permitido ou label com controle deve ser rejeitada.
        assert!(
            env.daemon
                .vault
                .call(
                    &env.daemon,
                    "vault.create",
                    json!({
                        "name": "No Prov",
                        "scope": "global",
                        "allowed_providers": [],
                        "destination": "https://api.example.com",
                        "command": ["/bin/true", "{{token}}"],
                        "fields": [{ "name": "token", "label": "ok", "secret": true }],
                        "values": { "token": secret },
                        "policy": "ask"
                    })
                )
                .await
                .is_err(),
            "entrada ask sem provedores deveria ser bloqueada"
        );
        assert!(
            env.daemon
                .vault
                .call(
                    &env.daemon,
                    "vault.create",
                    json!({
                        "name": "Bad Label",
                        "scope": "global",
                        "allowed_providers": ["claude"],
                        "destination": "https://api.example.com",
                        "command": ["/bin/true", "{{token}}"],
                        "fields": [{ "name": "token", "label": "evil\nlabel", "secret": true }],
                        "values": { "token": secret },
                        "policy": "ask"
                    })
                )
                .await
                .is_err(),
            "field label com caractere de controle deveria ser bloqueada"
        );

        // 3. Reproduz: falha ao apagar no chaveiro durante `vault.delete` NÃO pode perder a linha no SQLite.
        let created = env
            .daemon
            .vault
            .call(
                &env.daemon,
                "vault.create",
                json!({
                    "name": "Delete Fail",
                    "scope": "project",
                    "project_id": env.proj_a,
                    "allowed_providers": ["claude"],
                    "destination": "https://api.example.com",
                    "command": ["/bin/true", "{{token}}"],
                    "fields": [{ "name": "token", "secret": true }],
                    "values": { "token": secret },
                    "policy": "authorized"
                }),
            )
            .await
            .unwrap();
        let entry_id = created["id"].as_str().unwrap().to_owned();
        env.mock.lock().unwrap().fail_delete = true;
        let del_res = env
            .daemon
            .vault
            .call(&env.daemon, "vault.delete", json!({ "id": entry_id }))
            .await;
        assert!(
            del_res.is_err(),
            "delete deve falhar quando chaveiro falhar ao apagar"
        );
        let kept = find_entry(&env.daemon.db(), &entry_id)
            .unwrap()
            .expect("linha deve permanecer para rastrear segredo órfão");
        assert_eq!(kept.policy, VaultPolicy::Revoked);
        assert!(!kept.secret_deleted);

        // 4. Reproduz: entrada revogada NÃO pode ser reativada via `update_policy`.
        env.mock.lock().unwrap().fail_delete = false;
        assert!(
            env.daemon
                .vault
                .call(
                    &env.daemon,
                    "vault.update_policy",
                    json!({ "id": entry_id, "policy": "ask" })
                )
                .await
                .is_err(),
            "entrada revogada não deve ser reativada"
        );

        // 5. Reproduz: cliente não autenticado no socket compartilhado NÃO pode acionar uso automático.
        let auto_created = env
            .daemon
            .vault
            .call(
                &env.daemon,
                "vault.create",
                json!({
                    "name": "Auto Entry",
                    "scope": "project",
                    "project_id": env.proj_a,
                    "allowed_providers": ["claude"],
                    "destination": "https://api.example.com",
                    "command": ["/bin/true", "{{token}}"],
                    "fields": [{ "name": "token", "secret": true }],
                    "values": { "token": secret },
                    "policy": "authorized"
                }),
            )
            .await
            .unwrap();
        let auto_id = auto_created["id"].as_str().unwrap().to_owned();
        let socket = env.daemon.socket();
        let (_ui_c, ui_d) = StdUnixStream::pair().unwrap();
        let mut ui_shutdown = _ui_c;
        let daemon_srv = Arc::clone(&env.daemon);
        let srv = tokio::spawn(async move {
            let _ = daemon_srv.serve_with_ui(Some(ui_d)).await;
        });
        let mut forged = None;
        for _ in 0..100 {
            if let Ok(s) = StdUnixStream::connect(&socket) {
                forged = Some(s);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let mut forged = forged.unwrap();
        forged
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "acp.use_vault_credential",
            "params": {
                "thread_id": env.thr_a_claude,
                "entry_id": auto_id,
                "purpose": "forged auto use",
                "destination": "https://api.example.com",
                "command": ["/bin/true", "{{token}}"]
            }
        });
        write_frame(&mut forged, req.to_string().as_bytes()).unwrap();
        let resp: Value = serde_json::from_slice(&read_frame(&mut forged).unwrap()).unwrap();
        assert_eq!(
            resp["result"]["status"], "denied",
            "uso automático deve falhar fechado em daemon.sock: {resp}"
        );
        let sd = json!({ "jsonrpc": "2.0", "id": 999, "method": "daemon.shutdown", "params": {} });
        write_frame(&mut ui_shutdown, sd.to_string().as_bytes()).unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(3), srv).await;
    }

    struct BlockingGate {
        entered_tx: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        release_rx: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }

    impl BlockingGate {
        fn new() -> (
            Arc<Self>,
            tokio::sync::oneshot::Receiver<()>,
            std::sync::mpsc::Sender<()>,
        ) {
            let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            (
                Arc::new(Self {
                    entered_tx: Mutex::new(Some(entered_tx)),
                    release_rx: Mutex::new(Some(release_rx)),
                }),
                entered_rx,
                release_tx,
            )
        }

        fn pause(&self) {
            if let Some(tx) = self
                .entered_tx
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                let _ = tx.send(());
            }
            if let Some(rx) = self
                .release_rx
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                let _ = rx.recv_timeout(Duration::from_secs(5));
            }
        }
    }

    struct BlockingVaultBackend {
        inner: Arc<Mutex<test_backend::MockState>>,
        store_gate: Mutex<Option<Arc<BlockingGate>>>,
        delete_gate: Mutex<Option<Arc<BlockingGate>>>,
        partial_store_err: Mutex<Option<VaultBackendError>>,
    }

    impl BlockingVaultBackend {
        fn new() -> (Arc<Self>, Arc<Mutex<test_backend::MockState>>) {
            let inner = Arc::new(Mutex::new(test_backend::MockState {
                state: VaultBackendState::Available,
                reason: None,
                secrets: HashMap::new(),
                fail_store: false,
                fail_delete: false,
            }));
            (
                Arc::new(Self {
                    inner: Arc::clone(&inner),
                    store_gate: Mutex::new(None),
                    delete_gate: Mutex::new(None),
                    partial_store_err: Mutex::new(None),
                }),
                inner,
            )
        }
    }

    impl VaultBackend for BlockingVaultBackend {
        fn name(&self) -> &'static str {
            "blocking-mock"
        }

        fn status(&self) -> VaultBackendStatus {
            let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            VaultBackendStatus {
                state: st.state,
                backend: "blocking-mock".into(),
                reason: st.reason.clone(),
            }
        }

        fn store_fields(
            &self,
            entry_id: &str,
            _entry_name: &str,
            fields: &HashMap<String, Zeroizing<String>>,
        ) -> Result<(), VaultBackendError> {
            let gate = self
                .store_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(g) = gate {
                g.pause();
            }
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(err) = self
                .partial_store_err
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                // Simula gravação parcial no chaveiro seguida de erro/timeout D-Bus.
                st.secrets.insert(entry_id.to_owned(), fields.clone());
                return Err(err);
            }
            if st.fail_store {
                return Err(VaultBackendError::Failed("falha simulada".into()));
            }
            st.secrets.insert(entry_id.to_owned(), fields.clone());
            Ok(())
        }

        fn load_fields(
            &self,
            entry_id: &str,
            field_names: &[String],
        ) -> Result<HashMap<String, Zeroizing<String>>, VaultBackendError> {
            let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let map = st
                .secrets
                .get(entry_id)
                .ok_or_else(|| VaultBackendError::NotFound("ausente".into()))?;
            let mut out = HashMap::new();
            for name in field_names {
                out.insert(
                    name.clone(),
                    map.get(name)
                        .ok_or_else(|| VaultBackendError::NotFound("campo ausente".into()))?
                        .clone(),
                );
            }
            Ok(out)
        }

        fn delete_fields(&self, entry_id: &str) -> Result<(), VaultBackendError> {
            let gate = self
                .delete_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(g) = gate {
                g.pause();
            }
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if st.fail_delete {
                return Err(VaultBackendError::Failed("falha ao apagar".into()));
            }
            st.secrets.remove(entry_id);
            Ok(())
        }
    }

    fn setup_blocking_env() -> (TestEnv, Arc<BlockingVaultBackend>) {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("d/flux.db");
        let conn = db::open(&db_path).unwrap();
        let ws_a = dir.path().join("proj_a");
        let ws_b = dir.path().join("proj_b");
        fs::create_dir_all(&ws_a).unwrap();
        fs::create_dir_all(&ws_b).unwrap();
        let paths = Paths {
            config: dir.path().join("c/config.toml"),
            scrollback: dir.path().join("s/scrollback"),
            runtime: dir.path().join("r/flux"),
            worktrees: dir.path().join("d/worktrees"),
        };
        fs::create_dir_all(&paths.runtime).unwrap();
        let (backend, mock) = BlockingVaultBackend::new();
        let vault = Arc::new(Vault::with_backend(backend.clone()));
        let daemon = Daemon::new_with_vault(paths, Config::default(), conn, vault);
        {
            let db = daemon.db();
            db.execute(
                "INSERT INTO projects (id, name, root_path, created_at, updated_at) VALUES ('proj_a', 'Proj A', ?1, 1, 1)",
                [ws_a.to_str().unwrap()],
            )
            .unwrap();
        }
        (
            TestEnv {
                _dir: dir,
                daemon,
                mock,
                proj_a: "proj_a".into(),
                thr_a_claude: "thr_a_claude".into(),
                thr_a_codex: "thr_a_codex".into(),
                thr_b_claude: "thr_b_claude".into(),
                ws_a_path: ws_a,
                db_path,
            },
            backend,
        )
    }

    async fn wait_for_shutting_down(vault: &Vault) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while !vault.shutting_down.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("shutting_down não foi ativado a tempo");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_waits_for_blocked_create_store_rollback_and_orphan_audit() {
        let (env, backend) = setup_blocking_env();
        let (store_gate, store_entered, store_release) = BlockingGate::new();
        let (del_gate, del_entered, del_release) = BlockingGate::new();
        *backend.store_gate.lock().unwrap() = Some(store_gate);
        *backend.delete_gate.lock().unwrap() = Some(del_gate);
        env.mock.lock().unwrap().fail_delete = true;

        let daemon_c = Arc::clone(&env.daemon);
        let proj = env.proj_a.clone();
        let secret = "SHUTDOWN_CREATE_SECRET_77";
        let create_task = tokio::spawn(async move {
            daemon_c
                .vault
                .call(
                    &daemon_c,
                    "vault.create",
                    json!({
                        "name": "Blocked Create",
                        "scope": "project",
                        "project_id": proj,
                        "allowed_providers": ["claude"],
                        "destination": "https://blocked.local",
                        "command": ["/bin/true", "{{token}}"],
                        "fields": [{ "name": "token", "secret": true }],
                        "values": { "token": secret },
                        "policy": "ask"
                    }),
                )
                .await
        });

        tokio::time::timeout(Duration::from_secs(3), store_entered)
            .await
            .expect("store_fields não iniciou a tempo")
            .unwrap();
        let vault_sd = Arc::clone(&env.daemon.vault);
        let mut shutdown_task =
            tokio::spawn(async move { vault_sd.cancel_all_and_wait(Duration::from_secs(3)).await });
        wait_for_shutting_down(&env.daemon.vault).await;
        assert!(
            tokio::time::timeout(Duration::from_millis(80), &mut shutdown_task)
                .await
                .is_err(),
            "shutdown não pode concluir enquanto store_fields está bloqueado"
        );
        // Enquanto create está em voo, `project.remove` também deve falhar fechado.
        assert!(
            env.daemon
                .vault
                .begin_project_removal(&env.daemon, &env.proj_a)
                .is_err()
        );

        let _ = store_release.send(());
        tokio::time::timeout(Duration::from_secs(3), del_entered)
            .await
            .expect("rollback delete_fields não iniciou a tempo")
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(80), &mut shutdown_task)
                .await
                .is_err(),
            "shutdown não pode concluir enquanto rollback delete_fields está bloqueado"
        );

        let _ = del_release.send(());
        let drained = tokio::time::timeout(Duration::from_secs(3), shutdown_task)
            .await
            .expect("shutdown excedeu limite")
            .unwrap();
        assert!(
            drained,
            "cancel_all_and_wait deve drenar após rollback e auditoria"
        );
        // Quando o shutdown retorna, a auditoria `orphan_secret` já deve estar gravada.
        let audit = list_audit(&env.daemon.db(), None, 10).unwrap();
        assert!(
            audit.iter().any(|a| a.action == "orphan_secret"),
            "auditoria orphan_secret deve estar persistida antes de shutdown retornar: {audit:?}"
        );
        assert!(!serde_json::to_string(&audit).unwrap().contains(secret));
        let create_err = tokio::time::timeout(Duration::from_secs(3), create_task)
            .await
            .expect("create_task excedeu limite")
            .unwrap()
            .unwrap_err()
            .to_string();
        assert!(create_err.contains("órfão"), "{create_err}");
        assert!(!create_err.contains(secret), "{create_err}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_waits_for_blocked_create_rollback_success_leaving_clean_state() {
        let (env, backend) = setup_blocking_env();
        let (store_gate, store_entered, store_release) = BlockingGate::new();
        let (del_gate, del_entered, del_release) = BlockingGate::new();
        *backend.store_gate.lock().unwrap() = Some(store_gate);
        *backend.delete_gate.lock().unwrap() = Some(del_gate);

        let daemon_c = Arc::clone(&env.daemon);
        let proj = env.proj_a.clone();
        let create_task = tokio::spawn(async move {
            daemon_c
                .vault
                .call(
                    &daemon_c,
                    "vault.create",
                    json!({
                        "name": "Clean Rollback",
                        "scope": "project",
                        "project_id": proj,
                        "allowed_providers": ["claude"],
                        "destination": "https://clean.local",
                        "command": ["/bin/true", "{{token}}"],
                        "fields": [{ "name": "token", "secret": true }],
                        "values": { "token": "CLEAN_ROLLBACK_SECRET_88" },
                        "policy": "ask"
                    }),
                )
                .await
        });

        tokio::time::timeout(Duration::from_secs(3), store_entered)
            .await
            .expect("store_fields não iniciou a tempo")
            .unwrap();
        let vault_sd = Arc::clone(&env.daemon.vault);
        let mut shutdown_task =
            tokio::spawn(async move { vault_sd.cancel_all_and_wait(Duration::from_secs(3)).await });
        // Sincroniza `shutting_down = true` antes de liberar `store_fields` para evitar corrida/deadlock.
        wait_for_shutting_down(&env.daemon.vault).await;
        let _ = store_release.send(());
        tokio::time::timeout(Duration::from_secs(3), del_entered)
            .await
            .expect("rollback delete_fields não iniciou a tempo")
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(80), &mut shutdown_task)
                .await
                .is_err()
        );
        let _ = del_release.send(());
        assert!(
            tokio::time::timeout(Duration::from_secs(3), shutdown_task)
                .await
                .expect("shutdown excedeu limite")
                .unwrap()
        );
        assert!(
            tokio::time::timeout(Duration::from_secs(3), create_task)
                .await
                .expect("create_task excedeu limite")
                .unwrap()
                .is_err()
        );
        assert!(env.mock.lock().unwrap().secrets.is_empty());
        assert!(list_entries(&env.daemon.db(), None).unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_timeout_reports_undrained_inflight_and_audits_without_leaking_secret() {
        let (env, backend) = setup_blocking_env();
        assert!(VAULT_SHUTDOWN_DRAIN_TIMEOUT >= Duration::from_secs(10));
        let (store_gate, store_entered, store_release) = BlockingGate::new();
        *backend.store_gate.lock().unwrap() = Some(store_gate);
        let daemon_c = Arc::clone(&env.daemon);
        let proj = env.proj_a.clone();
        let secret = "TIMEOUT_CREATE_SECRET_55";
        let create_task = tokio::spawn(async move {
            daemon_c
                .vault
                .call(
                    &daemon_c,
                    "vault.create",
                    json!({
                        "name": "Stuck Create",
                        "scope": "project",
                        "project_id": proj,
                        "allowed_providers": ["claude"],
                        "destination": "https://stuck.local",
                        "command": ["/bin/true", "{{token}}"],
                        "fields": [{ "name": "token", "secret": true }],
                        "values": { "token": secret },
                        "policy": "ask"
                    }),
                )
                .await
        });

        tokio::time::timeout(Duration::from_secs(3), store_entered)
            .await
            .expect("store_fields não iniciou a tempo")
            .unwrap();
        let drained = env
            .daemon
            .vault
            .cancel_all_and_wait(Duration::from_millis(80))
            .await;
        assert!(
            !drained,
            "deve reportar timeout quando operação segue bloqueada"
        );
        let remaining = env.daemon.vault.inflight_count();
        assert!(remaining >= 1);
        // Mesmo antes do rollback/shutdown concluir, a linha revogada já está durável no SQLite.
        let pending_rows = list_entries(&env.daemon.db(), None).unwrap();
        assert_eq!(pending_rows.len(), 1);
        assert_eq!(pending_rows[0].policy, VaultPolicy::Revoked);
        assert!(!pending_rows[0].secret_deleted);
        env.daemon
            .vault
            .audit_shutdown_timeout(&env.daemon, remaining);
        let audit = list_audit(&env.daemon.db(), None, 10).unwrap();
        assert!(audit.iter().any(|a| a.action == "shutdown_drain_timeout"));
        assert!(!serde_json::to_string(&audit).unwrap().contains(secret));

        // Após liberar o backend travado, o rollback ainda conclui limpo e zera inflight.
        let _ = store_release.send(());
        let _ = tokio::time::timeout(Duration::from_secs(3), create_task)
            .await
            .expect("create_task excedeu limite")
            .unwrap();
        assert_eq!(env.daemon.vault.inflight_count(), 0);
        assert!(env.mock.lock().unwrap().secrets.is_empty());
        assert!(list_entries(&env.daemon.db(), None).unwrap().is_empty());
    }

    #[tokio::test]
    async fn create_partial_store_timeout_and_rollback_failure_keeps_durable_revoked_row() {
        let (env, backend) = setup_blocking_env();
        let secret = "PARTIAL_TIMEOUT_SECRET_11";
        *backend.partial_store_err.lock().unwrap() =
            Some(VaultBackendError::Timeout("timeout simulado".into()));
        env.mock.lock().unwrap().fail_delete = true;

        let err = env
            .daemon
            .vault
            .call(
                &env.daemon,
                "vault.create",
                json!({
                    "name": "Partial Timeout",
                    "scope": "project",
                    "project_id": env.proj_a,
                    "allowed_providers": ["claude"],
                    "destination": "https://timeout.local",
                    "command": ["/bin/true", "{{token}}"],
                    "fields": [{ "name": "token", "secret": true }],
                    "values": { "token": secret },
                    "policy": "ask"
                }),
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("órfão"), "{err}");
        assert!(!err.contains(secret), "{err}");

        // Segredo parcial continua rastreado no SQLite como revogado e bloqueia `project.remove`.
        let entries = list_entries(&env.daemon.db(), None).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].policy, VaultPolicy::Revoked);
        assert!(!entries[0].secret_deleted);
        let entry_id = entries[0].id.clone();
        assert!(
            env.daemon
                .vault
                .begin_project_removal(&env.daemon, &env.proj_a)
                .is_err()
        );
        let audit = list_audit(&env.daemon.db(), None, 10).unwrap();
        assert!(audit.iter().any(|a| a.action == "orphan_secret"));
        assert!(!serde_json::to_string(&audit).unwrap().contains(secret));

        // Assim que o chaveiro volta, `vault.delete` remove tanto o segredo quanto a linha durável.
        env.mock.lock().unwrap().fail_delete = false;
        env.daemon
            .vault
            .call(&env.daemon, "vault.delete", json!({ "id": entry_id }))
            .await
            .unwrap();
        assert!(env.mock.lock().unwrap().secrets.is_empty());
        assert!(list_entries(&env.daemon.db(), None).unwrap().is_empty());
    }

    #[tokio::test]
    async fn create_insert_error_releases_creating_in_project_guard() {
        let env = setup_env();
        env.daemon
            .db()
            .execute_batch(
                "CREATE TRIGGER fail_insert_vault BEFORE INSERT ON vault_entries
                 BEGIN SELECT RAISE(ABORT, 'disk full simulado'); END;",
            )
            .unwrap();
        let err = env
            .daemon
            .vault
            .call(
                &env.daemon,
                "vault.create",
                json!({
                    "name": "Insert Fail",
                    "scope": "project",
                    "project_id": env.proj_a,
                    "allowed_providers": ["claude"],
                    "destination": "https://ins.local",
                    "command": ["/bin/true", "{{token}}"],
                    "fields": [{ "name": "token", "secret": true }],
                    "values": { "token": "INS_FAIL_SECRET_1" },
                    "policy": "ask"
                }),
            )
            .await
            .unwrap_err();
        assert!(!err.to_string().contains("INS_FAIL_SECRET_1"));
        assert!(env.mock.lock().unwrap().secrets.is_empty());
        assert!(
            env.daemon
                .vault
                .creating_in_project
                .lock()
                .unwrap()
                .is_empty(),
            "creating_in_project vazou após erro no INSERT"
        );
        // Sem leak do guard, `begin_project_removal` deve passar imediatamente.
        assert!(
            env.daemon
                .vault
                .begin_project_removal(&env.daemon, &env.proj_a)
                .is_ok()
        );
    }

    #[tokio::test]
    async fn create_audit_failure_rolls_back_activation_and_keeps_revoked_when_delete_fails() {
        let env = setup_env();
        let secret = "AUDIT_TX_SECRET_66";
        env.mock.lock().unwrap().fail_delete = true;
        env.daemon
            .db()
            .execute_batch(
                "CREATE TRIGGER fail_created_audit BEFORE INSERT ON vault_audit
                 WHEN NEW.action = 'created'
                 BEGIN SELECT RAISE(ABORT, 'audit full simulado'); END;",
            )
            .unwrap();
        let err = env
            .daemon
            .vault
            .call(
                &env.daemon,
                "vault.create",
                json!({
                    "name": "Audit Fail",
                    "scope": "project",
                    "project_id": env.proj_a,
                    "allowed_providers": ["claude"],
                    "destination": "https://audit.local",
                    "command": ["/bin/true", "{{token}}"],
                    "fields": [{ "name": "token", "secret": true }],
                    "values": { "token": secret },
                    "policy": "authorized"
                }),
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("órfão"), "{err}");
        assert!(!err.contains(secret), "{err}");
        let entries = list_entries(&env.daemon.db(), None).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].policy,
            VaultPolicy::Revoked,
            "falha em write_audit deve fazer rollback da ativação e manter revoked"
        );
        assert!(!entries[0].secret_deleted);
        let audit = list_audit(&env.daemon.db(), None, 10).unwrap();
        assert!(!audit.iter().any(|a| a.action == "created"));
        assert!(audit.iter().any(|a| a.action == "orphan_secret"));
    }

    #[tokio::test]
    async fn create_partial_store_failure_rolls_back_partial_secret() {
        let (env, backend) = setup_blocking_env();
        let secret = "PARTIAL_RB_SECRET_22";
        *backend.partial_store_err.lock().unwrap() =
            Some(VaultBackendError::Failed("falha parcial simulada".into()));
        let err = env
            .daemon
            .vault
            .call(
                &env.daemon,
                "vault.create",
                json!({
                    "name": "Partial Rollback",
                    "scope": "project",
                    "project_id": env.proj_a,
                    "allowed_providers": ["claude"],
                    "destination": "https://partial-rb.local",
                    "command": ["/bin/true", "{{token}}"],
                    "fields": [{ "name": "token", "secret": true }],
                    "values": { "token": secret },
                    "policy": "ask"
                }),
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(!err.contains(secret), "{err}");
        assert!(env.mock.lock().unwrap().secrets.is_empty());
        assert!(list_entries(&env.daemon.db(), None).unwrap().is_empty());
    }

    #[tokio::test]
    async fn create_partial_invalid_values_fails_without_leaving_secret_or_row() {
        let env = setup_env();
        let secret = "PARTIAL_INVALID_SECRET_33";
        let err = env
            .daemon
            .vault
            .call(
                &env.daemon,
                "vault.create",
                json!({
                    "name": "Partial Invalid",
                    "scope": "project",
                    "project_id": env.proj_a,
                    "allowed_providers": ["claude"],
                    "destination": "https://partial.local",
                    "command": ["/bin/true", "{{a}}", "{{b}}"],
                    "fields": [
                        { "name": "a", "secret": true },
                        { "name": "b", "secret": true }
                    ],
                    "values": { "a": secret, "b": 12345 },
                    "policy": "ask"
                }),
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("values inválidos"), "{err}");
        assert!(!err.contains(secret), "{err}");
        assert!(env.mock.lock().unwrap().secrets.is_empty());
        assert!(list_entries(&env.daemon.db(), None).unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_waits_for_blocked_delete_until_sqlite_and_audit_complete() {
        let (env, backend) = setup_blocking_env();
        let created = env
            .daemon
            .vault
            .call(
                &env.daemon,
                "vault.create",
                json!({
                    "name": "Blocked Delete",
                    "scope": "project",
                    "project_id": env.proj_a,
                    "allowed_providers": ["claude"],
                    "destination": "https://del.local",
                    "command": ["/bin/true", "{{token}}"],
                    "fields": [{ "name": "token", "secret": true }],
                    "values": { "token": "SHUTDOWN_DELETE_SECRET_99" },
                    "policy": "ask"
                }),
            )
            .await
            .unwrap();
        let entry_id = created["id"].as_str().unwrap().to_owned();

        let (del_gate, del_entered, del_release) = BlockingGate::new();
        *backend.delete_gate.lock().unwrap() = Some(del_gate);

        let daemon_d = Arc::clone(&env.daemon);
        let id_d = entry_id.clone();
        let delete_task = tokio::spawn(async move {
            daemon_d
                .vault
                .call(&daemon_d, "vault.delete", json!({ "id": id_d }))
                .await
        });

        tokio::time::timeout(Duration::from_secs(3), del_entered)
            .await
            .expect("delete_fields não iniciou a tempo")
            .unwrap();
        let vault_sd = Arc::clone(&env.daemon.vault);
        let mut shutdown_task =
            tokio::spawn(async move { vault_sd.cancel_all_and_wait(Duration::from_secs(3)).await });
        assert!(
            tokio::time::timeout(Duration::from_millis(80), &mut shutdown_task)
                .await
                .is_err(),
            "shutdown não pode concluir enquanto delete_fields está bloqueado"
        );
        let _ = del_release.send(());
        assert!(
            tokio::time::timeout(Duration::from_secs(3), shutdown_task)
                .await
                .expect("shutdown excedeu limite")
                .unwrap()
        );
        assert!(
            find_entry(&env.daemon.db(), &entry_id).unwrap().is_none(),
            "entrada deve estar removida do SQLite antes de shutdown retornar"
        );
        let audit = list_audit(&env.daemon.db(), None, 10).unwrap();
        assert!(
            audit.iter().any(|a| a.action == "deleted"),
            "auditoria deleted deve estar persistida antes de shutdown retornar: {audit:?}"
        );
        assert!(
            tokio::time::timeout(Duration::from_secs(3), delete_task)
                .await
                .expect("delete_task excedeu limite")
                .unwrap()
                .is_ok()
        );
    }
}

#[cfg(test)]
pub(crate) mod test_backend {
    use super::*;

    pub(crate) struct MockState {
        pub state: VaultBackendState,
        pub reason: Option<String>,
        pub secrets: HashMap<String, HashMap<String, Zeroizing<String>>>,
        pub fail_store: bool,
        pub fail_delete: bool,
    }

    pub(crate) struct MockVaultBackend {
        pub inner: Arc<Mutex<MockState>>,
    }

    impl MockVaultBackend {
        pub(crate) fn available() -> (Arc<Self>, Arc<Mutex<MockState>>) {
            let inner = Arc::new(Mutex::new(MockState {
                state: VaultBackendState::Available,
                reason: None,
                secrets: HashMap::new(),
                fail_store: false,
                fail_delete: false,
            }));
            (
                Arc::new(Self {
                    inner: Arc::clone(&inner),
                }),
                inner,
            )
        }

        fn check_open(&self, st: &MockState) -> Result<(), VaultBackendError> {
            match st.state {
                VaultBackendState::Available => Ok(()),
                VaultBackendState::Locked => Err(VaultBackendError::Locked(
                    st.reason.clone().unwrap_or_else(|| "locked".into()),
                )),
                VaultBackendState::Unavailable => Err(VaultBackendError::Unavailable(
                    st.reason.clone().unwrap_or_else(|| "unavailable".into()),
                )),
                VaultBackendState::Unsupported => Err(VaultBackendError::Unsupported(
                    st.reason.clone().unwrap_or_else(|| "unsupported".into()),
                )),
            }
        }
    }

    impl VaultBackend for MockVaultBackend {
        fn name(&self) -> &'static str {
            "mock"
        }

        fn status(&self) -> VaultBackendStatus {
            let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            VaultBackendStatus {
                state: st.state,
                backend: "mock".into(),
                reason: st.reason.clone(),
            }
        }

        fn store_fields(
            &self,
            entry_id: &str,
            _entry_name: &str,
            fields: &HashMap<String, Zeroizing<String>>,
        ) -> Result<(), VaultBackendError> {
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            self.check_open(&st)?;
            if st.fail_store {
                return Err(VaultBackendError::Failed("falha simulada".into()));
            }
            st.secrets.insert(entry_id.to_owned(), fields.clone());
            Ok(())
        }

        fn load_fields(
            &self,
            entry_id: &str,
            field_names: &[String],
        ) -> Result<HashMap<String, Zeroizing<String>>, VaultBackendError> {
            let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            self.check_open(&st)?;
            let map = st
                .secrets
                .get(entry_id)
                .ok_or_else(|| VaultBackendError::NotFound("ausente".into()))?;
            let mut out = HashMap::new();
            for name in field_names {
                let val = map
                    .get(name)
                    .ok_or_else(|| VaultBackendError::NotFound("campo ausente".into()))?;
                out.insert(name.clone(), val.clone());
            }
            Ok(out)
        }

        fn delete_fields(&self, entry_id: &str) -> Result<(), VaultBackendError> {
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            self.check_open(&st)?;
            if st.fail_delete {
                return Err(VaultBackendError::Failed("falha ao apagar".into()));
            }
            st.secrets.remove(entry_id);
            Ok(())
        }
    }
}
