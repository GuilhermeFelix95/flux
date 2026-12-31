use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct BotWork {
    pub thread_id: String,
    pub skills: Vec<BotSkill>,
    pub available_skills: Vec<crate::ChatCommand>,
    pub routines: Vec<BotRoutine>,
    pub runs: Vec<BotRun>,
    #[serde(default)]
    pub delegations: Vec<BotDelegation>,
    #[serde(default)]
    pub code_runs: Vec<crate::SubagentInfo>,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BotSkill {
    pub id: String,
    pub name: String,
    pub instructions: String,
    pub enabled: bool,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BotRoutine {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub minute_of_day: u32,
    pub enabled: bool,
    pub next_at: i64,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BotRun {
    pub id: String,
    pub name: String,
    pub scheduled_at: i64,
    pub status: String,
    pub error: Option<String>,
    pub turn_number: Option<u32>,
    pub output: Option<String>,
}

/// Proposta ou repasse aprovado pela interface, sempre para um único destinatário.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BotDelegation {
    pub id: String,
    pub source_thread_id: String,
    pub target_thread_id: String,
    pub source_name: String,
    pub target_name: String,
    pub task: String,
    pub status: String,
    pub error: Option<String>,
    pub created_at: i64,
    pub output: Option<String>,
}
