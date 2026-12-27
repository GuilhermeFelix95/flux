use serde::{Deserialize, Serialize};

use crate::AgentState;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Provider {
    pub id: String,
    pub command: Vec<String>,
    /// O executável foi encontrado no `PATH` do daemon.
    pub available: bool,
    /// Modelos e efforts em cache para exibição imediata no seletor.
    #[serde(default)]
    pub config_options: Vec<ConfigOption>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
pub struct ProviderUsage {
    pub provider_id: String,
    pub available: bool,
    pub turns: u64,
    pub context_used: u64,
    pub context_size: u64,
    pub cost_usd: Option<f64>,
    pub quota_note: Option<String>,
}
