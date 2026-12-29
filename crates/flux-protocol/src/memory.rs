//! Contratos de memória persistente (independente de conversa, escopo global ou projeto).

use serde::{Deserialize, Serialize};

/// Limite máximo de caracteres por entrada de memória.
pub const MAX_MEMORY_CONTENT_CHARS: usize = 1000;

/// Orçamento máximo de caracteres de memória anexados opcionalmente ao `wire_prompt`.
pub const MAX_MEMORY_PROMPT_CHARS: usize = 4000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryScope {
    Global,
    Project,
}

impl MemoryScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project => "project",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "global" => Some(Self::Global),
            "project" => Some(Self::Project),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub id: String,
    pub scope: MemoryScope,
    #[serde(default)]
    pub project_id: Option<String>,
    pub content: String,
    pub confirmed: bool,
    pub created_at: i64,
    pub updated_at: i64,
}
