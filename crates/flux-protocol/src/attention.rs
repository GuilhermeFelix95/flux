//! Pendências que exigem o usuário. Só identificadores, nunca o conteúdo.

use crate::{tr, trf};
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
            Self::Approval => tr!(
                "Uma aprovação está aguardando você.",
                "An approval is waiting for you."
            ),
            Self::Question => tr!(
                "Uma pergunta aguarda sua resposta.",
                "A question is waiting for your answer."
            ),
            Self::Credential => tr!(
                "Um agente pediu credenciais.",
                "An agent requested credentials."
            ),
            Self::Worktree => tr!(
                "Uma worktree aguarda aprovação.",
                "A worktree is waiting for approval."
            ),
            Self::Vault => tr!(
                "O cofre aguarda sua autorização.",
                "The vault is waiting for your authorization."
            ),
            Self::Failure => tr!("Um agente falhou.", "An agent failed."),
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
        many => Some(trf!(
            "{} itens precisam da sua atenção.",
            "{} items need your attention.",
            many.len()
        )),
    }
}
