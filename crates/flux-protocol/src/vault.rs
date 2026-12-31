//! Contratos do cofre persistente de credenciais do Flux (apenas metadados — nunca valores).

use crate::{tr, trf};
use serde::{Deserialize, Serialize};

use crate::{CredentialFieldSpec, MemoryScope, validate_credential_request_spec};

/// Timeout máximo (em segundos) de uma execução de comando usando credencial do cofre.
pub const VAULT_EXEC_TIMEOUT_SECS: u64 = 120;

/// Máximo de eventos de auditoria retornados por consulta.
pub const MAX_VAULT_AUDIT_LIMIT: usize = 200;

/// Limite global de aprovações pendentes do cofre em memória.
pub const MAX_PENDING_VAULT_APPROVALS: usize = 16;

/// Limite de aprovações pendentes do cofre por thread.
pub const MAX_PENDING_VAULT_PER_THREAD: usize = 4;

/// Tamanho máximo do campo `purpose` em solicitações de uso do cofre.
pub const MAX_VAULT_PURPOSE_CHARS: usize = 300;

/// Execução de comandos usando credenciais persistidas do cofre permanece DESABILITADA
/// (fail-closed) enquanto não houver sandbox/executor imposto pelo SO que elimine bypass por
/// wrappers, symlinks, setuid/setgid e TOCTOU. Uma blocklist de nomes não é fronteira de segurança.
pub const VAULT_EXECUTION_ENABLED: bool = false;

/// Estado real do armazenamento seguro nativo do sistema operacional.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultBackendState {
    Available,
    Locked,
    Unavailable,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultBackendStatus {
    pub state: VaultBackendState,
    pub backend: String,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Política de autorização de uma credencial persistente do cofre.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultPolicy {
    Ask,
    Authorized,
    Revoked,
}

impl VaultPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Authorized => "authorized",
            Self::Revoked => "revoked",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "ask" => Some(Self::Ask),
            "authorized" => Some(Self::Authorized),
            "revoked" => Some(Self::Revoked),
            _ => None,
        }
    }
}

/// Metadados de uma credencial persistida no cofre (zero valores secretos).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultEntry {
    pub id: String,
    pub name: String,
    pub scope: MemoryScope,
    #[serde(default)]
    pub project_id: Option<String>,
    pub allowed_providers: Vec<String>,
    pub destination: String,
    pub command: Vec<String>,
    pub fields: Vec<CredentialFieldSpec>,
    pub policy: VaultPolicy,
    pub secret_deleted: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Registro sanitizado de auditoria do cofre (nunca contém valores nem saída do comando).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultAuditEntry {
    pub id: i64,
    #[serde(default)]
    pub entry_id: Option<String>,
    pub entry_name: String,
    pub action: String,
    pub actor: String,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub provider_id: Option<String>,
    pub detail: String,
    pub created_at: i64,
}

/// Estado final retornado ao agente/MCP ao solicitar uso de uma credencial do cofre.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultUseStatus {
    Completed,
    Failed,
    Cancelled,
    Expired,
    Denied,
}

/// Pedido de aprovação pendente para uma credencial com política `ask` (sem valores nem token).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultApprovalRequest {
    pub request_id: String,
    pub entry_id: String,
    pub entry_name: String,
    pub thread_id: String,
    #[serde(default)]
    pub requested_by_task_id: Option<String>,
    pub provider_id: String,
    #[serde(default)]
    pub project_id: Option<String>,
    pub purpose: String,
    pub destination: String,
    pub command: Vec<String>,
    /// `true` quando a solicitação veio do socket local compartilhado (`daemon.sock`),
    /// cuja identidade de sessão não pode ser autenticada contra processos do mesmo UID.
    #[serde(default)]
    pub caller_unverified: bool,
    pub created_at: i64,
    pub expires_at: i64,
}

/// Resposta retornada ao MCP e emitida à UI (sem valores nem saída).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultUseResponse {
    pub request_id: String,
    pub thread_id: String,
    pub entry_id: String,
    pub status: VaultUseStatus,
}

/// Valida um `entry_id` de cofre contra path traversal e caracteres inválidos.
pub fn validate_vault_id(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 96
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(tr!(
            "identificador do cofre inválido",
            "invalid vault identifier"
        )
        .into());
    }
    Ok(())
}

const BLOCKED_VAULT_PROGRAMS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "fish",
    "ksh",
    "csh",
    "tcsh",
    "ash",
    "busybox",
    "python",
    "python2",
    "python3",
    "node",
    "nodejs",
    "deno",
    "bun",
    "ruby",
    "perl",
    "php",
    "lua",
    "awk",
    "gawk",
    "mawk",
    "sed",
    "env",
    "xargs",
    "find",
    "exec",
    "eval",
    "timeout",
    "nohup",
    "nice",
    "setsid",
    "strace",
    "ltrace",
    "gdb",
    "lldb",
    "socat",
    "nc",
    "ncat",
    "netcat",
    "telnet",
    "cat",
    "head",
    "tail",
    "dd",
    "cp",
    "mv",
    "tee",
    "base64",
    "xxd",
    "od",
    "strings",
    "tar",
    "zip",
    "gzip",
    "powershell",
    "pwsh",
    "cmd",
    "cmd.exe",
    "wscript",
    "cscript",
    "mshta",
    "rundll32",
    "regsvr32",
    "jq",
    "vim",
    "nvim",
    "emacs",
    "less",
    "more",
    "git",
    "ssh",
    "scp",
    "rsync",
];

/// Retorna `true` se o nome base do executável pertencer à lista defensiva de shells,
/// interpretadores e utilitários genéricos. Não é fronteira de segurança isolada.
pub fn is_blocked_vault_basename(base: &str) -> bool {
    let lower = base.to_ascii_lowercase();
    if BLOCKED_VAULT_PROGRAMS.contains(&lower.as_str()) {
        return true;
    }
    ["python", "ruby", "perl", "php", "lua", "node"]
        .iter()
        .any(|prefix| {
            lower
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit() || c == '.'))
        })
}

/// Valida o `program` (argv[0]) exigindo caminho absoluto seguro, sem traversal nem shells/interpretadores.
pub fn validate_vault_program(program: &str) -> Result<(), String> {
    if program.trim().is_empty() || program.chars().any(char::is_control) {
        return Err(tr!(
            "executável do comando inválido",
            "invalid command executable"
        )
        .into());
    }
    if !program.starts_with('/') {
        return Err(tr!(
            "executável do cofre deve usar caminho absoluto (ex.: /usr/bin/curl)",
            "the vault executable must use an absolute path (e.g. /usr/bin/curl)"
        )
        .into());
    }
    if program.contains('\\') {
        return Err(tr!(
            "barra invertida não permitida no executável",
            "backslash not allowed in the executable"
        )
        .into());
    }
    if program.split('/').any(|seg| seg == "..") {
        return Err(tr!(
            "executável não pode conter segmento `..`",
            "the executable cannot contain a `..` segment"
        )
        .into());
    }
    if program.contains("{{") || program.contains("}}") {
        return Err(tr!(
            "executável não pode conter marcadores de credencial",
            "the executable cannot contain credential markers"
        )
        .into());
    }
    let Some(base) = program.rsplit('/').next().filter(|s| !s.is_empty()) else {
        return Err(tr!(
            "executável do comando inválido",
            "invalid command executable"
        )
        .into());
    };
    if is_blocked_vault_basename(base) {
        return Err(trf!(
            "executável `{base}` bloqueado no cofre (shells, interpretadores e utilitários genéricos não são permitidos)",
            "executable `{base}` is blocked in the vault (shells, interpreters and generic utilities are not allowed)"
        ));
    }
    Ok(())
}

/// Valida os metadados de uma entrada do cofre antes de cadastrar ou executar.
pub fn validate_vault_entry_spec(
    name: &str,
    destination: &str,
    command: &[String],
    fields: &[CredentialFieldSpec],
    allowed_providers: &[String],
    policy: VaultPolicy,
) -> Result<(), String> {
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() || trimmed_name.chars().count() > 120 {
        return Err("`name` deve ter entre 1 e 120 caracteres".into());
    }
    if trimmed_name.chars().any(char::is_control) {
        return Err(tr!(
            "`name` não pode conter caracteres de controle",
            "`name` cannot contain control characters"
        )
        .into());
    }
    if destination.chars().any(char::is_control) {
        return Err(tr!(
            "`destination` não pode conter caracteres de controle",
            "`destination` cannot contain control characters"
        )
        .into());
    }
    validate_credential_request_spec(trimmed_name, destination, command, fields)?;
    validate_vault_program(&command[0])?;
    for field in fields {
        if field.label.chars().count() > 120 || field.label.chars().any(char::is_control) {
            return Err(trf!(
                "rótulo inválido para o campo `{}`",
                "invalid label for field `{}`",
                field.name
            ));
        }
    }
    for arg in command.iter().skip(1) {
        if arg.contains('\0') {
            return Err(tr!(
                "argumentos não podem conter byte NUL",
                "arguments cannot contain a NUL byte"
            )
            .into());
        }
    }
    let mut seen_providers = std::collections::HashSet::with_capacity(allowed_providers.len());
    for provider in allowed_providers {
        let valid = !provider.is_empty()
            && provider.len() <= 128
            && provider
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '@' | ':'));
        if !valid {
            return Err(trf!(
                "identificador de provedor inválido: `{provider}`",
                "invalid provider identifier: `{provider}`"
            ));
        }
        if !seen_providers.insert(provider.as_str()) {
            return Err(format!("provedor duplicado: `{provider}`"));
        }
    }
    if policy != VaultPolicy::Revoked && allowed_providers.is_empty() {
        return Err(tr!(
            "selecione ao menos um provedor permitido",
            "select at least one allowed provider"
        )
        .into());
    }
    Ok(())
}
