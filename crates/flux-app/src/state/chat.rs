//! Uma conversa montada a partir do histórico e dos eventos `acp.event`.

use flux_protocol::{ChatAttachment, ChatCommand, ConfigOption};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Text(String),
    Thought(String),
    Tool {
        id: String,
        title: String,
        failed: bool,
    },
    Permission {
        request_id: u64,
        title: String,
        allowed: Option<bool>,
    },
    Error(String),
    /// Aviso do Flux sobre a sessão (não é erro).
    Notice(String),
}

/// Reúne pontos isolados intercalados com ações, sem descartar seu conteúdo.
pub fn visible_items(items: &[Item]) -> Vec<(usize, Item)> {
    let visible: Vec<_> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| !matches!(item, Item::Tool { .. } | Item::Thought(_)))
        .collect();
    let mut result = Vec::new();
    let mut i = 0;
    while i < visible.len() {
        let (at, item) = visible[i];
        if matches!(item, Item::Text(text) if text == ".") {
            let mut end = i + 1;
            while end < visible.len()
                && matches!(visible[end].1, Item::Text(text) if text == ".")
                && items[visible[end - 1].0 + 1..visible[end].0]
                    .iter()
                    .any(|item| matches!(item, Item::Tool { .. }))
            {
                end += 1;
            }
            if end > i + 1 {
                result.push((at, Item::Text(vec!["."; end - i].join(" "))));
                i = end;
                continue;
            }
        }
        result.push((at, item.clone()));
        i += 1;
    }
    result
}

#[derive(Default, Clone)]
pub struct Turn {
    pub number: u32,
    pub prompt: String,
    pub running: bool,
    /// Checkpoints de antes e depois.
    pub checkpoint: Option<(u32, u32)>,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub items: Vec<Item>,
    /// Anexos enviados junto desta mensagem.
    pub attachments: Vec<ChatAttachment>,
    /// Alterações do turno, quando abertas.
    pub diff: Option<String>,
}

#[derive(Default, Clone)]
pub struct Chat {
    pub turns: Vec<Turn>,
    pub config_options: Vec<ConfigOption>,
    /// Comandos/skills anunciados pelo agente ACP nesta sessão.
    pub commands: Vec<ChatCommand>,
    /// Janela de contexto atual da sessão (reportada pelo `UsageUpdate` ACP).
    pub context_used: u64,
    pub context_size: u64,
    pub context_cost_usd: Option<f64>,
    /// Muda a cada novidade, para a rolagem acompanhar.
    pub version: u64,
}

/// Formata contagens de tokens de forma compacta (`850`, `125k`, `1M`, `1.2M`).
pub fn format_compact_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        let m = n as f64 / 1_000_000.0;
        if (m - m.round()).abs() < 0.05 {
            format!("{:.0}M", m.round())
        } else {
            format!("{m:.1}M")
        }
    } else if n >= 1_000 {
        let k = n as f64 / 1_000.0;
        if k >= 100.0 || (k - k.round()).abs() < 0.05 {
            format!("{:.0}k", k.round())
        } else {
            format!("{k:.1}k")
        }
    } else {
        n.to_string()
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn checkpoint(value: &Value) -> Option<(u32, u32)> {
    let (before, after) = value.as_str()?.split_once("..")?;
    Some((before.parse().ok()?, after.parse().ok()?))
}

impl Chat {
    /// Substitui tudo pelo que o daemon respondeu em `acp.thread_history`.
    pub fn load(&mut self, history: &Value) {
        self.turns = history["turns"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| Turn {
                number: t["turn"].as_u64().unwrap_or_default() as u32,
                prompt: text(&t["prompt"]),
                running: matches!(t["status"].as_str(), Some("running" | "waiting_approval")),
                checkpoint: checkpoint(&t["checkpoint"]),
                started_at: t["started_at"].as_i64(),
                finished_at: t["finished_at"].as_i64(),
                ..Turn::default()
            })
            .collect();
        self.config_options =
            serde_json::from_value(history["config_options"].clone()).unwrap_or_default();
        self.commands = serde_json::from_value(history["commands"].clone()).unwrap_or_default();
        if let Some(size) = history["usage"]["size"].as_u64()
            && size > 0
        {
            self.context_used = history["usage"]["used"].as_u64().unwrap_or(0);
            self.context_size = size;
            self.context_cost_usd = history["usage"]["cost_usd"].as_f64();
        }
        for event in history["events"].as_array().into_iter().flatten() {
            let turn = event["turn"].as_u64().unwrap_or_default() as u32;
            let kind = event["kind"].as_str().unwrap_or_default();
            self.apply(kind, turn, &event["data"]);
        }
        self.version += 1;
    }

    pub fn apply(&mut self, kind: &str, number: u32, data: &Value) {
        if kind == "config_options" {
            if let Ok(options) = serde_json::from_value(data["options"].clone()) {
                self.config_options = options;
            }
            return;
        }
        if kind == "commands" {
            if let Ok(commands) = serde_json::from_value(data["commands"].clone()) {
                self.commands = commands;
            }
            return;
        }
        if kind == "usage" {
            let size = data["size"].as_u64().unwrap_or(0);
            if size > 0 {
                self.context_used = data["used"].as_u64().unwrap_or(0);
                self.context_size = size;
                self.context_cost_usd = data["cost_usd"].as_f64();
            }
            return;
        }
        if kind == "turn_started" {
            self.turns.push(Turn {
                number,
                prompt: text(&data["prompt"]),
                running: true,
                started_at: data["started_at"].as_i64(),
                ..Turn::default()
            });
        }
        let Some(turn) = self.turns.iter_mut().find(|t| t.number == number) else {
            return;
        };
        self.version += 1;
        match kind {
            "message" => match turn.items.last_mut() {
                Some(Item::Text(open)) => open.push_str(&text(&data["text"])),
                _ => turn.items.push(Item::Text(text(&data["text"]))),
            },
            "thought" => match turn.items.last_mut() {
                Some(Item::Thought(open)) => open.push_str(&text(&data["text"])),
                _ => turn.items.push(Item::Thought(text(&data["text"]))),
            },
            "tool_call" => turn.items.push(Item::Tool {
                id: text(&data["toolCallId"]),
                title: text(&data["title"]),
                failed: data["status"] == "failed",
            }),
            "tool_call_update" => {
                let target = data["toolCallId"].as_str().unwrap_or_default();
                for item in &mut turn.items {
                    if let Item::Tool { id, title, failed } = item
                        && id == target
                    {
                        if let Some(new) = data["title"].as_str() {
                            *title = new.to_owned();
                        }
                        *failed |= data["status"] == "failed";
                    }
                }
            }
            "permission_requested" => turn.items.push(Item::Permission {
                request_id: data["request_id"].as_u64().unwrap_or_default(),
                title: text(&data["title"]),
                allowed: None,
            }),
            "permission_resolved" => {
                for item in &mut turn.items {
                    if let Item::Permission {
                        request_id,
                        allowed,
                        ..
                    } = item
                        && data["request_id"].as_u64() == Some(*request_id)
                    {
                        *allowed = data["allowed"].as_bool();
                    }
                }
            }
            "error" => turn.items.push(Item::Error(text(&data["message"]))),
            "notice" => turn.items.push(Item::Notice(text(&data["message"]))),
            "attachments" => {
                if let Ok(atts) = serde_json::from_value(data["attachments"].clone()) {
                    turn.attachments = atts;
                }
            }
            "turn_finished" => {
                turn.running = false;
                turn.checkpoint = checkpoint(&data["checkpoint"]);
                turn.finished_at = data["finished_at"].as_i64();
            }
            _ => {}
        }
    }

    pub fn has_diff(&self, number: u32) -> bool {
        self.turns
            .iter()
            .any(|t| t.number == number && t.diff.is_some())
    }

    pub fn set_diff(&mut self, number: u32, diff: Option<String>) {
        if let Some(turn) = self.turns.iter_mut().find(|t| t.number == number) {
            turn.diff = diff;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reproduces_isolated_dots_between_tool_calls() {
        let mut chat = Chat::default();
        chat.apply("turn_started", 1, &json!({"prompt": "editar plugin"}));
        for id in ["a", "b", "c"] {
            chat.apply("message", 1, &json!({"text": "."}));
            chat.apply(
                "tool_call",
                1,
                &json!({"toolCallId": id, "title": "comando"}),
            );
        }
        chat.apply("message", 1, &json!({"text": "Plugin simplificado."}));
        let texts: Vec<_> = chat.turns[0]
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, [".", ".", ".", "Plugin simplificado."]);
        let visible = visible_items(&chat.turns[0].items);
        eprintln!("eventos visíveis: {visible:?}");
        assert_eq!(
            visible,
            [
                (0, Item::Text(". . .".into())),
                (6, Item::Text("Plugin simplificado.".into()))
            ]
        );
    }

    #[test]
    fn isolated_dots_without_intervening_tools_stay_separate() {
        let items = vec![
            Item::Text(".".into()),
            Item::Thought("pensando".into()),
            Item::Text(".".into()),
        ];
        assert_eq!(
            visible_items(&items),
            [(0, Item::Text(".".into())), (2, Item::Text(".".into()))]
        );
    }

    #[test]
    fn history_and_live_events_build_the_same_turn() {
        let mut chat = Chat::default();
        chat.load(&json!({
            "turns": [{"turn": 1, "prompt": "oi", "status": "running", "checkpoint": null}],
            "events": [{"turn": 1, "kind": "message", "data": {"text": "Vou "}}],
        }));
        chat.apply("message", 1, &json!({"text": "rodar."}));
        chat.apply("tool_call", 1, &json!({"toolCallId": "a", "title": "Read"}));
        chat.apply(
            "tool_call_update",
            1,
            &json!({"toolCallId": "a", "title": "Read a.txt"}),
        );
        chat.apply(
            "permission_requested",
            1,
            &json!({"request_id": 1, "title": "cargo test"}),
        );
        chat.apply(
            "permission_resolved",
            1,
            &json!({"request_id": 1, "allowed": true}),
        );
        chat.apply(
            "turn_finished",
            1,
            &json!({"status": "completed", "checkpoint": "1..2"}),
        );

        let turn = &chat.turns[0];
        assert!(!turn.running);
        assert_eq!(turn.checkpoint, Some((1, 2)));
        assert_eq!(
            turn.items,
            [
                Item::Text("Vou rodar.".into()),
                Item::Tool {
                    id: "a".into(),
                    title: "Read a.txt".into(),
                    failed: false
                },
                Item::Permission {
                    request_id: 1,
                    title: "cargo test".into(),
                    allowed: Some(true)
                },
            ]
        );
    }

    #[test]
    fn tracks_context_usage_and_formats_compact_tokens() {
        assert_eq!(format_compact_tokens(850), "850");
        assert_eq!(format_compact_tokens(12_400), "12.4k");
        assert_eq!(format_compact_tokens(125_000), "125k");
        assert_eq!(format_compact_tokens(1_000_000), "1M");
        assert_eq!(format_compact_tokens(1_250_000), "1.2M");

        let mut chat = Chat::default();
        chat.load(&json!({
            "turns": [],
            "events": [],
            "usage": {"used": 50_000, "size": 200_000, "cost_usd": 0.12}
        }));
        assert_eq!(chat.context_used, 50_000);
        assert_eq!(chat.context_size, 200_000);
        assert_eq!(chat.context_cost_usd, Some(0.12));

        chat.apply(
            "usage",
            0,
            &json!({"used": 125_000, "size": 1_000_000, "cost_usd": 0.25}),
        );
        assert_eq!(chat.context_used, 125_000);
        assert_eq!(chat.context_size, 1_000_000);
        assert_eq!(chat.context_cost_usd, Some(0.25));
    }
}
