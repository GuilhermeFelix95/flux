use serde::{Deserialize, Serialize};

/// Máquina de estados de `01-domain-rules.md`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    #[default]
    Idle,
    Working,
    WaitingApproval,
    WaitingInput,
    Done,
    Error,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CreateTerminal {
    /// Vazio abre o shell configurado.
    #[serde(default)]
    pub command: Vec<String>,
    /// Define o diretório quando `cwd` está vazio.
    pub workspace_id: Option<String>,
    pub cwd: Option<String>,
    #[serde(default = "default_cols")]
    pub cols: u16,
    #[serde(default = "default_rows")]
    pub rows: u16,
}

fn default_cols() -> u16 {
    80
}

fn default_rows() -> u16 {
    24
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalInfo {
    pub id: String,
    pub workspace_id: Option<String>,
    pub title: String,
    pub cwd: String,
    pub state: AgentState,
    /// Mensagem do OSC 7501 ou da última notificação.
    pub message: Option<String>,
    pub exit_code: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(flatten)]
    pub info: TerminalInfo,
    pub cols: u16,
    pub rows: u16,
    /// Linhas visíveis em texto puro.
    pub lines: Vec<String>,
    /// Sequências ANSI que redesenham a tela.
    pub ansi: String,
}
