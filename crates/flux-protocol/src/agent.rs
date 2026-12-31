use crate::{tr, trf};
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::AgentState;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provider {
    pub id: String,
    pub command: Vec<String>,
    /// O executável foi encontrado no `PATH` do daemon.
    pub available: bool,
    /// Modelos e efforts em cache para exibição imediata no seletor.
    #[serde(default)]
    pub config_options: Vec<ConfigOption>,
    /// Nome de exibição customizado (ex.: `"Claude Code (trabalho)"`).
    #[serde(default)]
    pub label: Option<String>,
    /// CLI base para ícone/comportamento em contas adicionais (`"claude"`, `"codex"`, etc.).
    #[serde(default)]
    pub base: Option<String>,
    /// Variáveis de ambiente isoladas da conta (ex.: `CLAUDE_CONFIG_DIR`, `CODEX_HOME`).
    /// Nunca serializadas no RPC `acp.providers` para não expor caminhos/segredos do ambiente.
    #[serde(default, skip_serializing)]
    pub env: BTreeMap<String, String>,
    /// Verdadeiro se for uma conta adicional criada pelo usuário.
    #[serde(default)]
    pub custom_account: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub id: String,
    pub workspace_id: String,
    pub provider_id: String,
    pub title: String,
    /// `ask`, `auto_edit` ou `autonomous`.
    pub mode: String,
    pub state: AgentState,
}

/// Número máximo de anexos permitidos por mensagem no chat.
pub const MAX_CHAT_ATTACHMENTS: usize = 10;

/// Tamanho máximo em bytes permitido por anexo no chat (20 MiB).
pub const MAX_CHAT_ATTACHMENT_BYTES: u64 = 20 * 1024 * 1024;

/// Anexo enviado junto de uma mensagem no chat (imagem colada ou arquivo).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatAttachment {
    pub id: String,
    pub label: String,
    /// `"image"` ou `"file"`.
    pub kind: String,
    pub path: String,
    pub mime_type: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatCommand {
    /// Nome do comando ou skill sem `@` nem `/` (ex.: `"plugin"`, `"grill-me"`).
    pub name: String,
    /// Descrição curta exibida no autocomplete `@`.
    #[serde(default)]
    pub description: String,
    /// Origem: `"flux"`, `"agent"` ou `"skill"`.
    #[serde(default)]
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigChoice {
    pub value: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigOption {
    pub id: String,
    pub name: String,
    /// `model`, `thought_level`, etc.
    pub category: String,
    pub current: String,
    pub options: Vec<ConfigChoice>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageWindow {
    pub label: String,
    /// Percentual usado (0.0 a 100.0), quando a CLI reporta limite/quota.
    pub used_percent: Option<f32>,
    pub detail: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProviderUsage {
    pub provider_id: String,
    pub label: Option<String>,
    pub base: Option<String>,
    pub available: bool,
    pub plan: Option<String>,
    pub turns: u64,
    pub windows: Vec<UsageWindow>,
}

/// Uma pergunta estruturada enviada por um agente via MCP `flux_ask_question`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionSpec {
    pub question: String,
    pub options: Vec<String>,
    #[serde(default)]
    pub multi_select: bool,
}

/// Solicitação de perguntas pendente no daemon aguardando resposta na UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionRequest {
    pub request_id: String,
    pub thread_id: String,
    pub questions: Vec<QuestionSpec>,
}

/// Resposta do usuário a uma pergunta individual.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionAnswer {
    pub question: String,
    pub selected: Vec<String>,
    #[serde(default)]
    pub custom: Option<String>,
}

/// Resposta completa devolvida pela UI ao daemon e ao servidor MCP `flux_ask_question`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionResponse {
    pub request_id: String,
    pub cancelled: bool,
    pub answers: Vec<QuestionAnswer>,
}

/// Tempo máximo de vida (10 minutos) de um pedido de credenciais.
pub const CREDENTIAL_TTL_SECS: i64 = 600;

/// Número máximo de campos em um pedido de credenciais.
pub const MAX_CREDENTIAL_FIELDS: usize = 12;

/// Tamanho máximo em bytes permitido por campo de credencial (16 KiB).
pub const MAX_CREDENTIAL_VALUE_BYTES: usize = 16 * 1024;

/// Estado de um pedido de credenciais no daemon e na UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Cancelled,
    Expired,
}

impl CredentialStatus {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::Expired
        )
    }
}

/// Especificação de um campo de credencial (sem valor).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialFieldSpec {
    pub name: String,
    #[serde(default)]
    pub label: String,
    #[serde(default = "default_secret_true")]
    pub secret: bool,
    #[serde(default = "default_secret_true")]
    pub required: bool,
}

fn default_secret_true() -> bool {
    true
}

/// Pedido de credenciais enviado pelo daemon ao app (nunca contém valores nem saída).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialRequest {
    pub request_id: String,
    /// Conversa de origem (mesmo quando solicitado por um subagente delegado).
    pub thread_id: String,
    #[serde(default)]
    pub requested_by_task_id: Option<String>,
    pub purpose: String,
    pub destination: String,
    /// Comando em argv (sem shell), contendo marcadores `{{nome}}`.
    pub command: Vec<String>,
    pub fields: Vec<CredentialFieldSpec>,
    pub created_at: i64,
    pub expires_at: i64,
    pub status: CredentialStatus,
}

/// Resultado retornado ao MCP e emitido à UI (nunca contém valores nem stdout/stderr).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialResponse {
    pub request_id: String,
    pub thread_id: String,
    pub status: CredentialStatus,
}

/// Mensagem enfileirada no daemon enquanto um turno ou pedido ao usuário está ativo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedPrompt {
    pub id: String,
    pub thread_id: String,
    pub text: String,
    #[serde(default)]
    pub orchestrator_id: Option<String>,
    #[serde(default)]
    pub attachments: Vec<ChatAttachment>,
    #[serde(default)]
    pub include_memory: bool,
    #[serde(default)]
    pub memory_explicit_projects_only: bool,
    pub created_at: i64,
    /// `"awaiting_turn"`, `"awaiting_approval"` ou `"awaiting_response"`.
    pub status: String,
}

/// Pedido específico de aprovação de worktree vinculando UI e follow-up (uso único).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeApprovalRequest {
    pub request_id: String,
    pub thread_id: String,
    pub title: String,
    pub prompt: String,
    /// `"pending"`, `"approved"` ou `"rejected"`.
    pub status: String,
    #[serde(default)]
    pub mode: String,
    pub created_at: i64,
}

/// Tarefa temporária de follow-up vinculada à conversa de origem e ao mesmo projeto/workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FollowupTask {
    pub id: String,
    pub parent_thread_id: String,
    /// Thread real criada no SQLite para preservar todo o histórico após ocultar da sidebar.
    pub thread_id: String,
    pub workspace_id: String,
    pub title: String,
    pub prompt: String,
    /// `"waiting"`, `"running"`, `"completed"` ou `"failed"`.
    pub status: String,
    #[serde(default)]
    pub use_worktree: bool,
    #[serde(default)]
    pub include_memory: bool,
    #[serde(default)]
    pub memory_explicit_projects_only: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub summary: Option<String>,
    pub created_at: i64,
    #[serde(default)]
    pub finished_at: Option<i64>,
}

/// Valida os metadados de um pedido de credenciais e os marcadores `{{nome}}`.
pub fn validate_credential_request_spec(
    purpose: &str,
    destination: &str,
    command: &[String],
    fields: &[CredentialFieldSpec],
) -> Result<(), String> {
    if purpose.trim().is_empty() {
        return Err(tr!("`purpose` não pode ser vazio", "`purpose` cannot be empty").into());
    }
    if purpose.chars().count() > 500 {
        return Err(tr!(
            "`purpose` excede o limite de 500 caracteres",
            "`purpose` exceeds the 500-character limit"
        )
        .into());
    }
    if destination.trim().is_empty() {
        return Err(tr!(
            "`destination` não pode ser vazio",
            "`destination` cannot be empty"
        )
        .into());
    }
    if destination.chars().count() > 300 {
        return Err(tr!(
            "`destination` excede o limite de 300 caracteres",
            "`destination` exceeds the 300-character limit"
        )
        .into());
    }
    if command.is_empty() || command[0].trim().is_empty() {
        return Err(tr!(
            "`command` deve ser um argv não vazio",
            "`command` must be a non-empty argv"
        )
        .into());
    }
    if fields.is_empty() || fields.len() > MAX_CREDENTIAL_FIELDS {
        return Err(format!(
            "`fields` deve conter entre 1 e {MAX_CREDENTIAL_FIELDS} campos"
        ));
    }

    let mut names = std::collections::HashSet::with_capacity(fields.len());
    for field in fields {
        let name = field.name.as_str();
        let valid = !name.is_empty()
            && name.len() <= 64
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if !valid {
            return Err(trf!(
                "nome de campo inválido `{name}` (use apenas A-Z, a-z, 0-9, _ ou -)",
                "invalid field name `{name}` (use only A-Z, a-z, 0-9, _ or -)"
            ));
        }
        if !names.insert(name) {
            return Err(format!("campo duplicado `{name}`"));
        }
    }

    for arg in command {
        let mut rest = arg.as_str();
        while let Some(start) = rest.find("{{") {
            let after_open = &rest[start + 2..];
            let Some(end) = after_open.find("}}") else {
                return Err(tr!(
                    "marcador `{{` sem fechamento `}}` em `command`",
                    "`{{` marker without a closing `}}` in `command`"
                )
                .into());
            };
            let placeholder = &after_open[..end];
            if !names.contains(placeholder) {
                return Err(trf!(
                    "marcador `{{{{{placeholder}}}}}` não corresponde a nenhum campo declarado",
                    "marker `{{{{{placeholder}}}}}` does not match any declared field"
                ));
            }
            rest = &after_open[end + 2..];
        }
    }

    Ok(())
}

/// Estado de execução de um subagente isolado.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentStatus {
    Working,
    Completed,
    Failed,
    Cancelled,
}

/// Metadados e estado ao vivo de um subagente delegado por uma thread pai.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentInfo {
    pub task_id: String,
    pub parent_thread_id: String,
    pub child_thread_id: String,
    pub title: String,
    pub role: String,
    pub provider: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// `"shared"` ou `"worktree"`.
    pub isolation: String,
    #[serde(default)]
    pub worktree_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub status: SubagentStatus,
    #[serde(default)]
    pub last_action: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    pub started_at: i64,
    #[serde(default)]
    pub finished_at: Option<i64>,
    #[serde(default)]
    pub context_used: Option<u64>,
    #[serde(default)]
    pub context_size: Option<u64>,
}

fn default_orch_isolation() -> String {
    "shared".into()
}

/// Configuração do agente planejador/orquestrador em um perfil de orquestração.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrchestratorPlanner {
    pub provider: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

/// Papel delegável dentro de um perfil de orquestração.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrchestratorRole {
    pub id: String,
    pub name: String,
    pub provider: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default = "default_orch_isolation")]
    pub isolation: String,
    #[serde(default)]
    pub when: String,
}

/// Perfil declarativo de orquestração carregado de `<config_dir>/orchestrators/*.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrchestratorSpec {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub planner: OrchestratorPlanner,
    #[serde(default)]
    pub roles: Vec<OrchestratorRole>,
    #[serde(default)]
    pub error: Option<String>,
}
