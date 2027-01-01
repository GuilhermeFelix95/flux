use serde::{Deserialize, Serialize};

/// Situação de uma CLI de agente, para o primeiro acesso e para Provedores.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentTool {
    /// Mesmo id do provedor: `claude`, `codex`, `opencode`, `antigravity`, `grok`, `pi`.
    pub id: String,
    pub name: String,
    /// Tudo o que o agente precisa foi encontrado.
    pub installed: bool,
    /// `None` quando a CLI não informa se há uma conta conectada.
    pub logged_in: Option<bool>,
    /// Instalada pelo Flux, que então a atualiza sozinho.
    pub managed: bool,
    pub version: Option<String>,
    /// Versão nova disponível; só preenchida depois da checagem.
    pub update: Option<String>,
    /// Instalação ou atualização em andamento.
    pub busy: bool,
    pub percent: Option<u8>,
    pub error: Option<String>,
    /// Comando do terminal de login.
    pub login_command: Vec<String>,
}
