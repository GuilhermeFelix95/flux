//! Uma conversa montada a partir do histórico e dos eventos `acp.event`.

use flux_protocol::ConfigOption;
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
    /// Alterações do turno, quando abertas.
    pub diff: Option<String>,
}

#[derive(Default, Clone)]
pub struct Chat {
    pub turns: Vec<Turn>,
    pub config_options: Vec<ConfigOption>,
    /// Muda a cada novidade, para a rolagem acompanhar.
    pub version: u64,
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
}
