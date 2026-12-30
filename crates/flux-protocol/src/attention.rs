//! Pendências que exigem o usuário. Só identificadores, nunca o conteúdo.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionKind {
    Approval,
    Question,
    Credential,
    Worktree,
    Vault,
    Failure,
}

impl AttentionKind {
    /// Texto fixo, seguro para aparecer fora do Flux.
    pub fn summary(self) -> &'static str {
        match self {
            Self::Approval => "Uma aprovação está aguardando você.",
            Self::Question => "Uma pergunta aguarda sua resposta.",
            Self::Credential => "Um agente pediu credenciais.",
            Self::Worktree => "Uma worktree aguarda aprovação.",
            Self::Vault => "O cofre aguarda sua autorização.",
            Self::Failure => "Um agente falhou.",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttentionItem {
    pub key: String,
    pub kind: AttentionKind,
    pub thread_id: String,
}

impl AttentionItem {
    pub fn new(kind: AttentionKind, id: &str, thread_id: &str) -> Self {
        Self {
            key: format!("{kind:?}:{thread_id}:{id}"),
            kind,
            thread_id: thread_id.to_owned(),
        }
    }
}

/// Uma frase para várias pendências novas.
pub fn attention_message(kinds: &[AttentionKind]) -> Option<String> {
    match kinds {
        [] => None,
        [kind] => Some(kind.summary().to_owned()),
        many => Some(format!("{} itens precisam da sua atenção.", many.len())),
    }
}
