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
    #[serde(default)]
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
