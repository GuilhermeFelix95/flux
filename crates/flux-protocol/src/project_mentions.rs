//! Referências `#projeto` preservadas no histórico e expandidas com validação no daemon.
//! Não armazena `root_path` no token: nome e caminho confiáveis são resolvidos a partir do banco.

use std::ops::Range;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};

const PREFIX: &str = "#[flux-project:";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectMention {
    pub id: String,
    pub name: String,
}

pub fn encode_project_mention(mention: &ProjectMention) -> String {
    let bytes = serde_json::to_vec(mention).expect("project mention serializável");
    format!("{PREFIX}{}]", URL_SAFE_NO_PAD.encode(bytes))
}

pub fn project_mentions(text: &str) -> Vec<(Range<usize>, ProjectMention)> {
    let mut result = Vec::new();
    let mut pos = 0;
    while let Some(rel) = text[pos..].find(PREFIX) {
        let start = pos + rel;
        let value_start = start + PREFIX.len();
        let Some(end_rel) = text[value_start..].find(']') else {
            break;
        };
        let end = value_start + end_rel + 1;
        if end - value_start <= 16384
            && let Ok(bytes) = URL_SAFE_NO_PAD.decode(&text[value_start..end - 1])
            && let Ok(mention) = serde_json::from_slice::<ProjectMention>(&bytes)
            && !mention.id.trim().is_empty()
            && !mention.name.trim().is_empty()
        {
            result.push((start..end, mention));
            pos = end;
        } else {
            pos = value_start;
        }
    }
    result
}

/// Expande referências `#[flux-project:...]` usando um resolvedor confiável (ex.: banco SQLite).
/// Se o resolvedor retornar `None`, o projeto é marcado como indisponível sem inventar caminho.
pub fn expand_project_mentions_with(
    text: &str,
    mut resolve: impl FnMut(&str) -> Option<(String, String)>,
) -> String {
    let mut result = String::new();
    let mut pos = 0;
    for (range, mention) in project_mentions(text) {
        result.push_str(&text[pos..range.start]);
        if let Some((name, root_path)) = resolve(&mention.id) {
            result.push_str(&format!(
                "projeto {} (identificador: {}, caminho local: {})",
                serde_json::to_string(&name).unwrap_or_default(),
                serde_json::to_string(&mention.id).unwrap_or_default(),
                serde_json::to_string(&root_path).unwrap_or_default(),
            ));
        } else {
            result.push_str(&format!(
                "projeto {} (identificador: {}, indisponível ou removido)",
                serde_json::to_string(&mention.name).unwrap_or_default(),
                serde_json::to_string(&mention.id).unwrap_or_default(),
            ));
        }
        pos = range.end;
    }
    result.push_str(&text[pos..]);
    result
}

/// Rotula referências `#[flux-project:...]` usando um resolvedor confiável de nome quando disponível.
pub fn label_project_mentions_with(
    text: &str,
    mut resolve_name: impl FnMut(&str) -> Option<String>,
) -> String {
    let mut result = String::new();
    let mut pos = 0;
    for (range, mention) in project_mentions(text) {
        result.push_str(&text[pos..range.start]);
        result.push('#');
        let trusted = resolve_name(&mention.id).unwrap_or(mention.name);
        result.push_str(&trusted);
        pos = range.end;
    }
    result.push_str(&text[pos..]);
    result
}

pub fn label_project_mentions(text: &str) -> String {
    label_project_mentions_with(text, |_| None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_mentions_roundtrip_without_root_path_and_use_trusted_names() {
        let proj = ProjectMention {
            id: "proj_1".into(),
            name: "NomeAntigo".into(),
        };
        let token = encode_project_mention(&proj);
        assert!(!token.contains("root_path"));
        let text = format!("Veja {token} e issue #123");
        assert_eq!(project_mentions(&text)[0].1, proj);
        assert_eq!(
            label_project_mentions_with(&text, |id| (id == "proj_1").then(|| "Luna ADE".into())),
            "Veja #Luna ADE e issue #123"
        );
        assert_eq!(
            label_project_mentions(&text),
            "Veja #NomeAntigo e issue #123"
        );

        let expanded = expand_project_mentions_with(&text, |id| {
            (id == "proj_1").then(|| ("Luna ADE Real".into(), "/real/path".into()))
        });
        assert!(expanded.contains("Luna ADE Real"));
        assert!(expanded.contains("/real/path"));
        assert!(!expanded.contains("NomeAntigo"));
        assert!(expanded.ends_with("e issue #123"));

        let missing = expand_project_mentions_with(&text, |_| None);
        assert!(missing.contains("indisponível ou removido"));

        // Tokens legados com campos extras (ex.: `root_path` forjado) são ignorados com segurança.
        let raw =
            serde_json::json!({"id": "proj_1", "name": "Forjado", "root_path": "/etc/shadow"});
        let encoded = format!(
            "{PREFIX}{}]",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&raw).unwrap())
        );
        let safe = expand_project_mentions_with(&encoded, |id| {
            (id == "proj_1").then(|| ("Real".into(), "/ok".into()))
        });
        assert!(safe.contains("/ok") && !safe.contains("/etc/shadow") && !safe.contains("Forjado"));

        let malformed = format!("#[flux-project:invalido {token}");
        assert_eq!(project_mentions(&malformed).len(), 1);
    }
}
