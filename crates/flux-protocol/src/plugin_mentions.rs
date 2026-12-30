//! Referências de plugins preservadas no histórico e expandidas para o agente.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginMention {
    pub id: String,
    pub name: String,
    pub dir: String,
}

pub fn encode_plugin_mention(mention: &PluginMention) -> String {
    let bytes = serde_json::to_vec(mention).expect("plugin mention serializável");
    format!("$[flux-plugin:{}]", URL_SAFE_NO_PAD.encode(bytes))
}

pub fn plugin_mentions(text: &str) -> Vec<(Range<usize>, PluginMention)> {
    const PREFIX: &str = "$[flux-plugin:";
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
            && let Ok(mention) = serde_json::from_slice::<PluginMention>(&bytes)
            && !mention.id.is_empty()
            && !mention.name.is_empty()
            && !mention.dir.is_empty()
        {
            result.push((start..end, mention));
            pos = end;
        } else {
            pos = value_start;
        }
    }
    result
}

pub fn expand_plugin_mentions(text: &str) -> String {
    let mut result = String::new();
    let mut pos = 0;
    for (range, plugin) in plugin_mentions(text) {
        result.push_str(&text[pos..range.start]);
        result.push_str(&format!(
            "plugin {} (identificador: {}, caminho local: {})",
            serde_json::to_string(&plugin.name).unwrap_or_default(),
            serde_json::to_string(&plugin.id).unwrap_or_default(),
            serde_json::to_string(&plugin.dir).unwrap_or_default()
        ));
        pos = range.end;
    }
    result.push_str(&text[pos..]);
    result
}

pub fn label_plugin_mentions(text: &str) -> String {
    let mut result = String::new();
    let mut pos = 0;
    for (range, plugin) in plugin_mentions(text) {
        result.push_str(&text[pos..range.start]);
        result.push_str(&format!("${}", plugin.name));
        pos = range.end;
    }
    result.push_str(&text[pos..]);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mentions_round_trip_and_expand_without_changing_literal_dollars() {
        let plugin = PluginMention {
            id: "temas".into(),
            name: "Meus Temas".into(),
            dir: "/tmp/meus plugins/temas".into(),
        };
        let token = encode_plugin_mention(&plugin);
        let text = format!("Edite {token} e mantenha $5");
        assert_eq!(plugin_mentions(&text)[0].1, plugin);
        let expanded = expand_plugin_mentions(&text);
        assert!(expanded.contains("Meus Temas") && expanded.contains("/tmp/meus plugins/temas"));
        assert!(expanded.ends_with("e mantenha $5"));
        assert!(plugin_mentions("$[flux-plugin:inválido]").is_empty());
        let malformed = format!("$[flux-plugin:inválido {token}");
        assert_eq!(
            plugin_mentions(&malformed).len(),
            1,
            "referência válida após prefixo inválido deve sobreviver"
        );
    }
}
