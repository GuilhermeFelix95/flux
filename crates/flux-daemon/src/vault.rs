//! Cofre persistente de credenciais do Flux.
//!
//! Armazena apenas metadados no SQLite (`vault_entries` e `vault_audit`) e delega valores
//! secretos ao armazenamento seguro nativo do SO (Linux: Secret Service via D-Bus criptografado).
//! Falha fechado quando o backend está indisponível, bloqueado ou não suportado — nunca grava
//! segredos em texto simples.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use flux_protocol::{
    CREDENTIAL_TTL_SECS, CredentialFieldSpec, CredentialStatus, MAX_CREDENTIAL_VALUE_BYTES,
    MAX_VAULT_AUDIT_LIMIT, MemoryScope, VAULT_EXEC_TIMEOUT_SECS, VaultApprovalRequest,
    VaultAuditEntry, VaultBackendState, VaultBackendStatus, VaultEntry, VaultPolicy,
    VaultUseResponse, VaultUseStatus, validate_vault_entry_spec, validate_vault_id,
    validate_vault_program,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value, json};
use tokio::{
    sync::{broadcast, oneshot},
    task::spawn_blocking,
};
use zeroize::Zeroizing;

use crate::{credentials, memory, server::Daemon, workspace};

#[cfg(target_os = "linux")]
const SECRET_SERVICE_TIMEOUT: Duration = Duration::from_secs(5);
const VAULT_APP_ATTR: &str = "flux-ade";
const VAULT_KIND_ATTR: &str = "vault-field";

/// Erro sanitizado do backend nativo (nunca inclui valores secretos).
#[derive(Debug, Clone)]
pub enum VaultBackendError {
    Locked(String),
    Unavailable(String),
    Unsupported(String),
    NotFound(String),
    Failed(String),
}

impl std::fmt::Display for VaultBackendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Locked(msg)
            | Self::Unavailable(msg)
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
            Self::Unavailable(m) => (VaultBackendState::Unavailable, m.clone()),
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
            "Keychain do macOS ainda não implementado/validado nesta base.".into()
        } else if cfg!(target_os = "windows") {
            "Credential Manager/DPAPI do Windows adiado até a base Windows (Named Pipe/ConPTY)."
                .into()
        } else {
            "Armazenamento seguro nativo não suportado nesta plataforma.".into()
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
                Err(VaultBackendError::Unavailable(
                    "Tempo limite excedido ao consultar o Secret Service do sistema.".into(),
                ))
            };
            futures_lite::future::or(fut, timer).await
        })
    }

    async fn open_default_unlocked() -> Result<oo7::dbus::Collection, VaultBackendError> {
        // Exige sessão criptografada (DH + AES). Nunca usa `Service::new()` nem `Algorithm::Plain`.
        let service = oo7::dbus::Service::encrypted().await.map_err(|_| {
            VaultBackendError::Unavailable(
                "Secret Service indisponível ou sem suporte a sessão criptografada.".into(),
            )
        })?;
        let collection = service
            .with_alias(oo7::dbus::Service::DEFAULT_COLLECTION)
            .await
            .map_err(|_| {
                VaultBackendError::Unavailable("Falha ao consultar coleção padrão do chaveiro.".into())
            })?
            .ok_or_else(|| {
                VaultBackendError::Unavailable(
                    "Coleção padrão do chaveiro do sistema não encontrada.".into(),
                )
            })?;
        if collection.is_locked().await.map_err(|_| {
            VaultBackendError::Unavailable("Não foi possível verificar o estado do chaveiro.".into())
        })? {
            return Err(VaultBackendError::Locked(
                "Cofre do sistema bloqueado. Desbloqueie o chaveiro para continuar.".into(),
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
            VaultBackendError::Failed("Falha ao localizar segredos no chaveiro do sistema.".into())
        })?;
        for item in items {
            if item.is_locked().await.unwrap_or(true) {
                return Err(VaultBackendError::Locked(
                    "Item bloqueado no chaveiro do sistema; remova após desbloquear.".into(),
                ));
            }
            item.delete(None).await.map_err(|_| {
                VaultBackendError::Failed("Falha ao remover segredo do chaveiro do sistema.".into())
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
                        "Falha ao gravar credencial no chaveiro nativo do sistema.".into(),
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
                        "Falha ao consultar credencial no chaveiro do sistema.".into(),
                    )
                })?;
                let item = items.into_iter().next().ok_or_else(|| {
                    VaultBackendError::NotFound(
                        "Segredo ausente no chaveiro nativo do sistema.".into(),
                    )
                })?;
                if item.is_locked().await.unwrap_or(true) {
                    return Err(VaultBackendError::Locked(
                        "Cofre do sistema bloqueado. Desbloqueie o chaveiro para continuar.".into(),
                    ));
                }
                let secret = item.secret().await.map_err(|_| {
                    VaultBackendError::Failed(
                        "Falha ao ler credencial no chaveiro nativo do sistema.".into(),
                    )
                })?;
                let text = secret.as_str().ok_or_else(|| {
                    VaultBackendError::Failed("Formato de segredo inválido no chaveiro.".into())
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
    auth_token: Zeroizing<String>,
    reply: Option<oneshot::Sender<VaultUseResponse>>,
}

struct ActiveRun {
    entry_id: String,
    cancel: Arc<AtomicBool>,
}

/// Gerenciador do cofre persistente de credenciais no daemon.
pub struct Vault {
    backend: Arc<dyn VaultBackend>,
    events: broadcast::Sender<Value>,
    /// Serializa mutações, revogações e reservas de execução (evita corrida revoke vs use).
    state_lock: Mutex<()>,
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
        Self {
            backend,
            events,
            state_lock: Mutex::new(()),
            active_runs: Mutex::new(HashMap::new()),
            pending_approvals: Mutex::new(HashMap::new()),
        }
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

    fn cancel_active_and_pending(&self, entry_id: &str) {
        {
            let guard = self.active_runs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(runs) = guard.get(entry_id) {
                for run in runs {
                    run.cancel.store(true, Ordering::SeqCst);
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
                .filter(|(_, p)| p.req.entry_id == entry_id)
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

    fn register_active_run(&self, entry_id: &str) -> Arc<AtomicBool> {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut guard = self.active_runs.lock().unwrap_or_else(|e| e.into_inner());
        guard.entry(entry_id.to_owned()).or_default().push(ActiveRun {
            entry_id: entry_id.to_owned(),
            cancel: Arc::clone(&cancel),
        });
        cancel
    }

    fn unregister_active_run(&self, entry_id: &str, cancel: &Arc<AtomicBool>) {
        let mut guard = self.active_runs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(runs) = guard.get_mut(entry_id) {
            runs.retain(|r| !(r.entry_id == entry_id && Arc::ptr_eq(&r.cancel, cancel)));
            if runs.is_empty() {
                guard.remove(entry_id);
            }
        }
    }

    /// Lista entradas do cofre de um projeto antes de `project.remove` (para não apagar segredos
    /// se a remoção do projeto falhar).
    pub(crate) fn collect_project_entries(&self, daemon: &Daemon, project_id: &str) -> Vec<(String, String)> {
        let db = daemon.db();
        let Ok(mut stmt) = db.prepare(
            "SELECT id, name FROM vault_entries WHERE scope = 'project' AND project_id = ?1",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map([project_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        }) else {
            return Vec::new();
        };
        rows.filter_map(Result::ok).collect()
    }

    /// Cancela execuções ativas, registra auditoria e remove segredos nativos após `project.remove`
    /// ser concluído com sucesso.
    pub(crate) fn finish_project_cleanup(
        &self,
        daemon: &Daemon,
        project_id: &str,
        entries: Vec<(String, String)>,
    ) {
        if entries.is_empty() {
            return;
        }
        {
            let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
            let db = daemon.db();
            for (id, name) in &entries {
                self.cancel_active_and_pending(id);
                let _ = write_audit(
                    &db,
                    None,
                    name,
                    "project_removed",
                    "daemon",
                    None,
                    Some(project_id),
                    None,
                    "projeto removido",
                );
            }
        }
        for (id, _) in entries {
            let _ = self.backend.delete_fields(&id);
        }
        if self.events.receiver_count() > 0 {
            self.emit("updated", json!({}));
        }
    }

    /// Trata RPCs `vault.*` (chamados apenas por `ClientRole::Ui`).
    pub(crate) async fn call(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        method: &str,
        mut params: Value,
    ) -> Result<Value> {
        match method {
            "vault.status" => {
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
            "vault.create" => self.create_entry(daemon, params).await,
            "vault.update_policy" => {
                let id = params["id"].as_str().context("faltou id")?.to_owned();
                let policy_raw = params["policy"].as_str().context("faltou policy")?;
                let policy = VaultPolicy::parse(policy_raw)
                    .with_context(|| format!("política inválida: {policy_raw}"))?;
                self.update_policy(daemon, &id, policy).await
            }
            "vault.revoke" => {
                let id = params["id"].as_str().context("faltou id")?.to_owned();
                self.update_policy(daemon, &id, VaultPolicy::Revoked).await
            }
            "vault.delete" => {
                let id = params["id"].as_str().context("faltou id")?.to_owned();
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
                        .map(|p| {
                            json!({
                                "request": p.req,
                                "auth_token": p.auth_token.as_str(),
                            })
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
                        "aprovação expirada",
                    );
                    self.emit("approval_resolved", json!({ "response": resp }));
                }
                Ok(Value::Array(active))
            }
            "vault.resolve_approval" => {
                let request_id = params["request_id"]
                    .as_str()
                    .context("faltou request_id")?
                    .to_owned();
                let supplied_token = Zeroizing::new(
                    params["auth_token"].as_str().unwrap_or_default().to_owned(),
                );
                let approved = params["approved"]
                    .as_bool()
                    .context("faltou approved")?;
                credentials::zeroize_json_value(&mut params);
                self.resolve_approval(daemon, &request_id, &supplied_token, approved)
                    .await
            }
            _ => bail!("método do cofre desconhecido: {method}"),
        }
    }

    async fn create_entry(self: &Arc<Self>, daemon: &Arc<Daemon>, mut params: Value) -> Result<Value> {
        let name = params["name"].as_str().context("faltou name")?.trim().to_owned();
        let scope_raw = params["scope"].as_str().context("faltou scope")?;
        let scope = MemoryScope::parse(scope_raw)
            .with_context(|| format!("escopo inválido: {scope_raw}"))?;
        let project_id = params
            .get("project_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let allowed_providers: Vec<String> = serde_json::from_value(
            params
                .get("allowed_providers")
                .cloned()
                .unwrap_or_else(|| json!([])),
        )
        .context("allowed_providers inválido")?;
        let destination = params["destination"]
            .as_str()
            .context("faltou destination")?
            .trim()
            .to_owned();
        let command: Vec<String> = serde_json::from_value(params["command"].clone())
            .context("command inválido (esperado array de strings)")?;
        let fields: Vec<CredentialFieldSpec> =
            serde_json::from_value(params["fields"].clone()).context("fields inválidos")?;
        let policy = match params.get("policy").and_then(Value::as_str) {
            Some(raw) if !raw.is_empty() => {
                VaultPolicy::parse(raw).with_context(|| format!("política inválida: {raw}"))?
            }
            _ => VaultPolicy::Ask,
        };
        let mut raw_values: HashMap<String, String> =
            serde_json::from_value(params["values"].take()).context("values inválidos")?;
        credentials::zeroize_json_value(&mut params);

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
                "não é possível cadastrar uma credencial já revogada"
            );
            // Bloqueia colagem acidental de segredo em campos de metadado.
            ensure!(
                memory::detect_secret(&name).is_none(),
                "o nome parece conter um segredo; use apenas um rótulo descritivo"
            );
            ensure!(
                memory::detect_secret(&destination).is_none(),
                "o destino parece conter um segredo; informe apenas host/URL sem credenciais"
            );
            for arg in &command {
                ensure!(
                    memory::detect_secret(arg).is_none(),
                    "o comando contém padrão de segredo literal; use marcadores {{{{campo}}}}"
                );
            }
            for key in raw_values.keys() {
                ensure!(
                    fields.iter().any(|f| &f.name == key),
                    "campo desconhecido em values: {key}"
                );
            }
            let mut secret_values = HashMap::with_capacity(fields.len());
            for field in &fields {
                let mut val = raw_values.remove(&field.name).unwrap_or_default();
                if field.required {
                    ensure!(
                        !val.is_empty(),
                        "campo obrigatório não preenchido: {}",
                        field.name
                    );
                }
                ensure!(
                    val.len() <= MAX_CREDENTIAL_VALUE_BYTES,
                    "valor do campo excede o limite permitido"
                );
                let z = Zeroizing::new(val.clone());
                credentials::zeroize_string(&mut val);
                secret_values.insert(field.name.clone(), z);
            }
            Ok(secret_values)
        })();
        credentials::zeroize_map(&mut raw_values);
        let secret_values = validation?;

        let scoped_project_id = match scope {
            MemoryScope::Global => {
                ensure!(
                    project_id.is_none(),
                    "credencial global não deve informar project_id"
                );
                None
            }
            MemoryScope::Project => {
                let pid = project_id.context("credencial de projeto exige project_id")?;
                let exists: bool = daemon
                    .db()
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM projects WHERE id = ?1)",
                        [&pid],
                        |r| r.get(0),
                    )
                    .unwrap_or(false);
                ensure!(exists, "projeto não encontrado: {pid}");
                Some(pid)
            }
        };

        let id = format!("vlt_{}", credentials::random_hex(12)?);
        let ts = now_secs();
        let entry = VaultEntry {
            id: id.clone(),
            name: name.clone(),
            scope,
            project_id: scoped_project_id.clone(),
            allowed_providers,
            destination,
            command,
            fields,
            policy,
            secret_deleted: false,
            created_at: ts,
            updated_at: ts,
        };

        // Fail-closed: grava no cofre nativo ANTES de persistir metadados no SQLite.
        let vault_for_store = Arc::clone(self);
        let id_store = id.clone();
        let name_store = name.clone();
        let store_res = spawn_blocking(move || {
            let _guard = vault_for_store
                .state_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            vault_for_store
                .backend
                .store_fields(&id_store, &name_store, &secret_values)
        })
        .await?;
        if let Err(err) = store_res {
            bail!("{err}");
        }

        // Insere metadados no SQLite; em caso de falha, remove o segredo recém-gravado.
        let insert_res = (|| -> Result<()> {
            let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
            let db = daemon.db();
            insert_entry(&db, &entry)?;
            write_audit(
                &db,
                Some(&entry.id),
                &entry.name,
                "created",
                "ui",
                None,
                entry.project_id.as_deref(),
                None,
                &format!("escopo={} politica={}", entry.scope.as_str(), entry.policy.as_str()),
            )?;
            Ok(())
        })();
        if let Err(err) = insert_res {
            let vault_rb = Arc::clone(self);
            let id_rb = id.clone();
            let _ = spawn_blocking(move || vault_rb.backend.delete_fields(&id_rb)).await;
            return Err(err);
        }

        self.emit("updated", json!({}));
        Ok(serde_json::to_value(entry)?)
    }

    async fn update_policy(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        id: &str,
        policy: VaultPolicy,
    ) -> Result<Value> {
        validate_vault_id(id).map_err(|e| anyhow::anyhow!(e))?;

        let (entry_after, needs_delete_secret) = {
            let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
            let db = daemon.db();
            let mut entry = find_entry(&db, id)?
                .with_context(|| format!("credencial não encontrada no cofre: {id}"))?;
            if policy == VaultPolicy::Authorized {
                ensure!(
                    !entry.allowed_providers.is_empty(),
                    "uso automático exige ao menos um provedor permitido"
                );
                ensure!(
                    !entry.secret_deleted,
                    "segredo já removido do chaveiro nativo; cadastre novamente"
                );
            }
            if policy == VaultPolicy::Ask {
                ensure!(
                    !entry.secret_deleted,
                    "segredo já removido do chaveiro nativo; cadastre novamente"
                );
            }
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
                &format!("politica={}", policy.as_str()),
            )?;
            if policy != VaultPolicy::Ask {
                self.cancel_active_and_pending(id);
            }
            let needs_delete = policy == VaultPolicy::Revoked && !entry.secret_deleted;
            (entry, needs_delete)
        };

        let mut final_entry = entry_after;
        if needs_delete_secret {
            let vault_del = Arc::clone(self);
            let id_del = id.to_owned();
            let del_res = spawn_blocking(move || vault_del.backend.delete_fields(&id_del)).await?;
            let db = daemon.db();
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
                        "removido do chaveiro nativo",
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

        self.emit("updated", json!({}));
        Ok(serde_json::to_value(final_entry)?)
    }

    async fn delete_entry(self: &Arc<Self>, daemon: &Arc<Daemon>, id: &str) -> Result<Value> {
        validate_vault_id(id).map_err(|e| anyhow::anyhow!(e))?;
        let entry = {
            let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
            let db = daemon.db();
            let entry = find_entry(&db, id)?
                .with_context(|| format!("credencial não encontrada no cofre: {id}"))?;
            self.cancel_active_and_pending(id);
            entry
        };

        let mut secret_warning: Option<String> = None;
        if !entry.secret_deleted {
            let vault_del = Arc::clone(self);
            let id_del = id.to_owned();
            match spawn_blocking(move || vault_del.backend.delete_fields(&id_del)).await? {
                Ok(()) => {}
                Err(err) => {
                    secret_warning = Some(format!(
                        "Entrada removida do Flux; falha ao apagar no chaveiro nativo: {err}"
                    ));
                }
            }
        }

        {
            let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
            let db = daemon.db();
            let detail = if secret_warning.is_some() {
                "entrada removida com pendência no chaveiro"
            } else {
                "entrada e segredo removidos"
            };
            write_audit(
                &db,
                None,
                &entry.name,
                "deleted",
                "ui",
                None,
                entry.project_id.as_deref(),
                None,
                detail,
            )?;
            db.execute("DELETE FROM vault_entries WHERE id = ?1", [id])?;
        }

        self.emit("updated", json!({}));
        Ok(json!({ "deleted": true, "warning": secret_warning }))
    }

    /// Solicitação vinda de agente/MCP (`acp.use_vault_credential`).
    /// Nunca retorna valores nem saída do comando.
    pub(crate) async fn use_credential(
        self: &Arc<Self>,
        daemon: &Arc<Daemon>,
        params: Value,
    ) -> Result<Value> {
        let caller_thread = params["thread_id"]
            .as_str()
            .context("faltou thread_id")?
            .to_owned();
        let entry_id = params["entry_id"]
            .as_str()
            .context("faltou entry_id")?
            .trim()
            .to_owned();
        validate_vault_id(&entry_id).map_err(|e| anyhow::anyhow!(e))?;
        let purpose = params["purpose"]
            .as_str()
            .context("faltou purpose")?
            .trim()
            .to_owned();
        let destination = params["destination"]
            .as_str()
            .context("faltou destination")?
            .trim()
            .to_owned();
        let command: Vec<String> = serde_json::from_value(params["command"].clone())
            .context("command inválido (esperado array de strings)")?;
        ensure!(!purpose.is_empty() && purpose.chars().count() <= 500, "purpose inválido");
        ensure!(!command.is_empty(), "command não pode ser vazio");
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
                    "entrada inexistente",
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
                    "credencial revogada",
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
                MemoryScope::Project => entry.project_id.as_deref() == Some(ctx.project_id.as_str()),
            };
            let provider_ok = entry
                .allowed_providers
                .iter()
                .any(|p| p == &ctx.caller_provider_id);
            let destination_ok = entry.destination == destination;
            let command_ok = entry.command == command;
            if !(scope_ok && provider_ok && destination_ok && command_ok) {
                let reason = if !scope_ok {
                    "fora do escopo de projeto"
                } else if !provider_ok {
                    "provedor não autorizado"
                } else if !destination_ok {
                    "destino diferente do aprovado"
                } else {
                    "comando diferente do aprovado"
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
                let cancel = self.register_active_run(&entry.id);
                write_audit(
                    &db,
                    Some(&entry.id),
                    &entry.name,
                    "auto_used",
                    "agent",
                    Some(&ctx.origin_thread_id),
                    Some(&ctx.project_id),
                    Some(&ctx.caller_provider_id),
                    "uso automático dentro do escopo",
                )?;
                Ok::<_, ()>((entry, Some(cancel)))
            } else {
                write_audit(
                    &db,
                    Some(&entry.id),
                    &entry.name,
                    "approval_requested",
                    "agent",
                    Some(&ctx.origin_thread_id),
                    Some(&ctx.project_id),
                    Some(&ctx.caller_provider_id),
                    "aguardando aprovação na interface",
                )?;
                Ok((entry, None))
            }
        }
        .unwrap();

        let (entry, maybe_cancel) = decision;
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

        // Política `ask`: exige canal UI autenticado ativo (fail-closed).
        if !daemon.is_ui_channel_active() {
            let _ = write_audit(
                &daemon.db(),
                Some(&entry.id),
                &entry.name,
                "denied_backend",
                "daemon",
                Some(&ctx.origin_thread_id),
                Some(&ctx.project_id),
                Some(&ctx.caller_provider_id),
                "canal da interface indisponível",
            );
            bail!("aprovação do cofre indisponível: nenhum canal autenticado da UI conectado");
        }

        let created_at = now_secs();
        let req = VaultApprovalRequest {
            request_id: request_id.clone(),
            entry_id: entry.id.clone(),
            entry_name: entry.name.clone(),
            thread_id: ctx.origin_thread_id.clone(),
            requested_by_task_id: ctx.requested_by_task_id,
            provider_id: ctx.caller_provider_id.clone(),
            project_id: Some(ctx.project_id.clone()),
            purpose,
            destination,
            command,
            created_at,
            expires_at: created_at + CREDENTIAL_TTL_SECS,
        };
        let auth_token = Zeroizing::new(credentials::random_hex(16)?);
        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self
                .pending_approvals
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.insert(
                request_id.clone(),
                PendingVaultApproval {
                    req: req.clone(),
                    auth_token,
                    reply: Some(tx),
                },
            );
        }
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
                        "aprovação expirada",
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
            let entry = guard
                .get(request_id)
                .context("aprovação do cofre não encontrada ou já respondida")?;
            ensure!(
                !supplied_token.is_empty()
                    && credentials::constant_time_eq(supplied_token, entry.auth_token.as_str()),
                "token de autorização inválido"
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
                "aprovação expirada",
            );
            if let Some(tx) = pending.reply.take() {
                let _ = tx.send(resp.clone());
            }
            self.emit("approval_resolved", json!({ "response": resp }));
            bail!("aprovação do cofre expirada");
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
                "recusado pelo usuário",
            );
            if let Some(tx) = pending.reply.take() {
                let _ = tx.send(resp.clone());
            }
            self.emit("approval_resolved", json!({ "response": resp }));
            return serde_json::to_value(resp).map_err(Into::into);
        }

        // Revalida entrada/política/escopo sob `state_lock` antes de executar.
        let reserved = {
            let _guard = self.state_lock.lock().unwrap_or_else(|e| e.into_inner());
            let db = daemon.db();
            let entry = find_entry(&db, &pending.req.entry_id)?
                .context("credencial não encontrada no cofre")?;
            ensure!(
                entry.policy != VaultPolicy::Revoked && !entry.secret_deleted,
                "credencial foi revogada antes da execução"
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
                "escopo ou comando alterado antes da execução"
            );
            let ws_id: String = db
                .query_row(
                    "SELECT workspace_id FROM agent_threads WHERE id = ?1",
                    [&pending.req.thread_id],
                    |r| r.get(0),
                )
                .optional()?
                .context("thread de origem não encontrada")?;
            let ws_path = PathBuf::from(workspace::find(&db, &ws_id)?.path);
            let cancel = self.register_active_run(&entry.id);
            write_audit(
                &db,
                Some(&entry.id),
                &entry.name,
                "approval_approved",
                "ui",
                Some(&pending.req.thread_id),
                pending.req.project_id.as_deref(),
                Some(&pending.req.provider_id),
                "aprovado manualmente pelo usuário",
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
        if !cwd.is_dir() {
            self.unregister_active_run(&entry.id, &cancel);
            let _ = write_audit(
                &daemon.db(),
                Some(&entry.id),
                &entry.name,
                "failed",
                "daemon",
                Some(thread_id),
                (!project_id.is_empty()).then_some(project_id),
                Some(provider_id),
                "diretório do workspace ausente",
            );
            return VaultUseStatus::Failed;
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
                return (VaultUseStatus::Cancelled, "cancelled", "cancelado antes de executar");
            }
            let values = match vault_exec.backend.load_fields(&entry_id, &entry_fields) {
                Ok(v) => v,
                Err(err) => {
                    return match err {
                        VaultBackendError::Locked(_) => (
                            VaultUseStatus::Denied,
                            "denied_backend",
                            "cofre do sistema bloqueado",
                        ),
                        VaultBackendError::Unsupported(_) => (
                            VaultUseStatus::Denied,
                            "denied_backend",
                            "backend nativo não suportado",
                        ),
                        VaultBackendError::Unavailable(_) => (
                            VaultUseStatus::Denied,
                            "denied_backend",
                            "cofre do sistema indisponível",
                        ),
                        VaultBackendError::NotFound(_) => (
                            VaultUseStatus::Failed,
                            "failed",
                            "segredo ausente no chaveiro",
                        ),
                        VaultBackendError::Failed(_) => (
                            VaultUseStatus::Failed,
                            "failed",
                            "falha ao ler chaveiro nativo",
                        ),
                    };
                }
            };
            if cancel_run.load(Ordering::SeqCst) {
                drop(values);
                return (VaultUseStatus::Cancelled, "cancelled", "cancelado após leitura");
            }
            let mut secret_dir = match credentials::TempSecretDir::create(&runtime_dir) {
                Ok(d) => d,
                Err(_) => {
                    drop(values);
                    return (
                        VaultUseStatus::Failed,
                        "failed",
                        "falha ao criar diretório temporário privado",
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
                            "falha ao gravar arquivo temporário privado",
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
                    return (VaultUseStatus::Failed, "failed", "marcador de comando inválido");
                }
            };
            let exec_status = credentials::execute_command(
                &resolved,
                &cwd_buf,
                Duration::from_secs(VAULT_EXEC_TIMEOUT_SECS),
                &cancel_run,
                &expired,
            );
            secret_dir.wipe_and_remove();
            match exec_status {
                CredentialStatus::Completed => {
                    (VaultUseStatus::Completed, "completed", "execução concluída")
                }
                CredentialStatus::Failed => {
                    (VaultUseStatus::Failed, "failed", "comando retornou erro")
                }
                CredentialStatus::Cancelled => {
                    (VaultUseStatus::Cancelled, "cancelled", "execução cancelada/revogada")
                }
                CredentialStatus::Expired => {
                    (VaultUseStatus::Expired, "expired", "tempo limite excedido")
                }
                _ => (VaultUseStatus::Failed, "failed", "estado inesperado"),
            }
        })
        .await
        .unwrap_or((VaultUseStatus::Failed, "failed", "falha interna na execução"));

        self.unregister_active_run(&entry.id, &cancel);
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
                "command": ["true", "{{token}}"],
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
            ("ghp_abcdefghijklmnopqrstuvwxyz123456", "https://api.github.com", json!(["true", "{{token}}"])),
            ("Token", "https://admin:realpass99@api.github.com", json!(["true", "{{token}}"])),
            ("Token", "https://api.github.com", json!(["sh", "-c", "api_key=supersecretvalue99 {{token}}"])),
            ("Token", "https://api.github.com", json!(["../evil", "{{token}}"])),
            ("Token", "https://api.github.com", json!(["{{token}}", "arg"])),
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
                    "command": ["true", "{{token}}"],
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
        let report = env.ws_a_path.join("report.txt");
        let script = format!(
            "p=\"$1\"; mode=$(stat -c '%a' \"$p\"); echo \"MODE=$mode PATH=$p\" > {:?}; echo STDOUT_NOISE; test \"$(cat \"$p\")\" = \"{secret}\"",
            report
        );
        let approved_cmd = json!(["sh", "-c", script, "--", "{{token}}"]);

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
                    "command": ["cat", "{{token}}"]
                }),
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
            )
            .await
            .unwrap();
        assert_eq!(r_dest["status"], "denied");

        // 5. Uso automático exato dentro do escopo -> executa com arquivo 0600 e apaga imediatamente.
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
            )
            .await
            .unwrap();
        assert_eq!(r_ok["status"], "completed");
        assert!(!r_ok.to_string().contains(secret));
        assert!(!r_ok.to_string().contains("STDOUT_NOISE"));
        let report_text = fs::read_to_string(&report).unwrap();
        assert!(report_text.contains("MODE=600"));
        assert!(!report_text.contains(secret));
        let temp_path = report_text
            .split_whitespace()
            .find_map(|tok| tok.strip_prefix("PATH="))
            .unwrap();
        assert!(!std::path::Path::new(temp_path).exists());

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
            )
            .await
            .unwrap();
        assert_eq!(r_locked["status"], "denied");
    }

    #[tokio::test]
    async fn revoke_cancels_running_command_and_handles_locked_backend() {
        let env = setup_env();
        let secret = "REVOKE_RACE_SECRET_88";
        let started_marker = env.ws_a_path.join("started");
        let script = format!("echo \"$1\" > {:?}; sleep 30", started_marker);
        let cmd = json!(["sh", "-c", script, "--", "{{token}}"]);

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

        let daemon_run = Arc::clone(&env.daemon);
        let thr_run = env.thr_a_claude.clone();
        let eid_run = entry_id.clone();
        let cmd_run = cmd.clone();
        let task = tokio::spawn(async move {
            daemon_run
                .vault
                .use_credential(
                    &daemon_run,
                    json!({
                        "thread_id": thr_run,
                        "entry_id": eid_run,
                        "purpose": "long",
                        "destination": "https://long.local",
                        "command": cmd_run
                    }),
                )
                .await
                .unwrap()
        });

        for _ in 0..100 {
            if started_marker.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(started_marker.exists(), "comando não iniciou");
        let temp_file = fs::read_to_string(&started_marker).unwrap();

        // Bloqueia o chaveiro antes de revogar para validar `secret_deleted = false`.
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
        assert_eq!(res["status"], "cancelled");
        assert!(!std::path::Path::new(temp_file.trim()).exists());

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
        plain.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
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
                "command": ["true", "{{token}}"],
                "fields": [{ "name": "token", "secret": true }],
                "values": { "token": secret },
                "policy": "ask"
            }),
        );
        let entry_id = created["result"]["id"].as_str().unwrap().to_owned();

        // Agente solicita uso via socket compartilhado em outra thread.
        let sock_agent = socket.clone();
        let eid_agent = entry_id.clone();
        let thr_agent = env.thr_a_claude.clone();
        let agent_handle = std::thread::spawn(move || {
            let mut s = StdUnixStream::connect(&sock_agent).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            rpc(
                &mut s,
                1,
                "acp.use_vault_credential",
                json!({
                    "thread_id": thr_agent,
                    "entry_id": eid_agent,
                    "purpose": "test ask",
                    "destination": "https://ask.local",
                    "command": ["true", "{{token}}"]
                }),
            )
        });

        let pending = (0..100)
            .find_map(|_| {
                let res = rpc(&mut ui, 101, "vault.pending_approvals", json!({}));
                let arr = res["result"].as_array()?;
                if arr.is_empty() {
                    std::thread::sleep(Duration::from_millis(20));
                    None
                } else {
                    Some(arr[0].clone())
                }
            })
            .expect("aprovação pendente não apareceu na UI");
        let req_id = pending["request"]["request_id"].as_str().unwrap().to_owned();
        let auth_token = pending["auth_token"].as_str().unwrap().to_owned();

        // Cliente não autenticado NÃO consegue aprovar mesmo com o token e não recebe `vault.event`.
        let leaked = rpc(
            &mut plain,
            200,
            "vault.resolve_approval",
            json!({ "request_id": req_id, "auth_token": auth_token, "approved": true }),
        );
        assert!(leaked.get("error").is_some());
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
        plain.set_read_timeout(Some(Duration::from_secs(5))).unwrap();

        // UI aprova com token válido.
        let resolved = rpc(
            &mut ui,
            102,
            "vault.resolve_approval",
            json!({ "request_id": req_id, "auth_token": auth_token, "approved": true }),
        );
        assert_eq!(resolved["result"]["status"], "running");

        let agent_resp = agent_handle.join().unwrap();
        assert_eq!(agent_resp["result"]["status"], "completed");
        assert!(!agent_resp.to_string().contains(secret));

        // Replay do mesmo token é recusado.
        assert!(
            rpc(
                &mut ui,
                103,
                "vault.resolve_approval",
                json!({ "request_id": req_id, "auth_token": auth_token, "approved": true })
            )
            .get("error")
            .is_some()
        );

        // Desliga o daemon de teste.
        let _ = rpc(&mut ui, 999, "daemon.shutdown", json!({}));
        let _ = tokio::time::timeout(Duration::from_secs(3), srv).await;
    }

    #[test]
    fn project_cleanup_removes_secrets_and_preserves_audit() {
        let env = setup_env();
        let entry_id = "vlt_proj_clean_1";
        let entry = VaultEntry {
            id: entry_id.into(),
            name: "Token Projeto A".into(),
            scope: MemoryScope::Project,
            project_id: Some(env.proj_a.clone()),
            allowed_providers: vec!["claude".into()],
            destination: "https://a.local".into(),
            command: vec!["true".into(), "{{token}}".into()],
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

        let pending = env.daemon.vault.collect_project_entries(&env.daemon, &env.proj_a);
        assert_eq!(pending.len(), 1);
        env.daemon
            .db()
            .execute("DELETE FROM projects WHERE id = ?1", [&env.proj_a])
            .unwrap();
        env.daemon
            .vault
            .finish_project_cleanup(&env.daemon, &env.proj_a, pending);

        assert!(find_entry(&env.daemon.db(), entry_id).unwrap().is_none());
        assert!(!env.mock.lock().unwrap().secrets.contains_key(entry_id));
        let audit = list_audit(&env.daemon.db(), None, 10).unwrap();
        assert!(audit.iter().any(|a| a.action == "project_removed" && a.entry_id.is_none()));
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
