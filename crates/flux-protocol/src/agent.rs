use serde::{Deserialize, Serialize};

use crate::AgentState;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Provider {
    pub id: String,
    pub command: Vec<String>,
    /// O executável foi encontrado no `PATH` do daemon.
    pub available: bool,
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
