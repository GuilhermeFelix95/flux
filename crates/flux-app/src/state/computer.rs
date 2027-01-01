//! Controle da tela pelo agente: o que a interface mostra enquanto ele acontece.

use std::{collections::HashSet, path::PathBuf};

use serde_json::Value;

/// A conversa que está com a tela.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Control {
    pub thread: String,
    pub summary: String,
    /// Última captura; o daemon a apaga quando a resposta termina.
    pub image: Option<PathBuf>,
}

#[derive(Default)]
pub struct ComputerState {
    pub control: Option<Control>,
    /// Conversas na fila.
    pub waiting: HashSet<String>,
}

impl ComputerState {
    pub fn apply(&mut self, thread: &str, data: &Value) {
        match data["state"].as_str() {
            Some("waiting") => {
                self.waiting.insert(thread.to_owned());
            }
            Some("active") => {
                self.waiting.remove(thread);
                let control = self.control.get_or_insert_default();
                if control.thread != thread {
                    *control = Control {
                        thread: thread.to_owned(),
                        ..Control::default()
                    };
                }
                if let Some(summary) = data["summary"].as_str() {
                    control.summary = summary.to_owned();
                }
                if let Some(image) = data["image"].as_str() {
                    control.image = Some(image.into());
                }
            }
            _ => self.forget(thread),
        }
    }

    pub fn forget(&mut self, thread: &str) {
        self.waiting.remove(thread);
        if self.control.as_ref().is_some_and(|c| c.thread == thread) {
            self.control = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_screen_belongs_to_one_chat_and_leaves_when_its_answer_ends() {
        let mut state = ComputerState::default();
        state.apply(
            "a",
            &json!({"state": "active", "summary": "viu a tela", "image": "/tmp/0.png"}),
        );
        state.apply("b", &json!({"state": "waiting"}));
        state.apply(
            "a",
            &json!({"state": "active", "summary": "clicou", "image": null}),
        );
        let control = state.control.clone().unwrap();
        assert_eq!(
            (control.thread.as_str(), control.summary.as_str()),
            ("a", "clicou")
        );
        assert_eq!(control.image, Some(PathBuf::from("/tmp/0.png")));
        state.forget("b");
        assert!(state.control.is_some() && state.waiting.is_empty());
        state.apply("a", &json!({"state": "idle"}));
        assert_eq!(state.control, None);
    }
}
