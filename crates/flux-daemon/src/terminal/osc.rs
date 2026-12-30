//! Lê do fluxo do PTY os OSC que o alacritty ignora: 7501, 9, 777 e 133.

use std::collections::VecDeque;

use base64::{Engine, engine::general_purpose::GeneralPurpose};
use flux_protocol::AgentState;

/// Limite da especificação do OSC 7501, incluindo `ESC ]` e o terminador.
const MAX_SEQUENCE: usize = 4096;
const MAX_RECORDS: usize = 64;

#[derive(Debug, PartialEq)]
pub enum Signal {
    /// O programa perguntou se o OSC 7501 é suportado.
    Query,
    Changed,
    Notification(String),
}

#[derive(Default)]
enum Parse {
    #[default]
    Ground,
    Escape,
    Body,
    BodyEscape,
}

struct Record {
    id: String,
    state: AgentState,
    message: Option<String>,
}

#[derive(Default)]
pub struct Status {
    parse: Parse,
    body: Vec<u8>,
    overflow: bool,
    /// Do atualizado há mais tempo para o mais recente.
    records: VecDeque<Record>,
    /// Um programa já usou o OSC 7501: a heurística deixa de valer.
    pub reported: bool,
}

impl Status {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Signal> {
        let mut signals = Vec::new();
        for &byte in bytes {
            match self.parse {
                Parse::Ground if byte == 0x1b => self.parse = Parse::Escape,
                Parse::Ground => {}
                Parse::Escape if byte == b']' => {
                    self.body.clear();
                    self.overflow = false;
                    self.parse = Parse::Body;
                }
                Parse::Escape if byte == 0x1b => {}
                Parse::Escape => self.parse = Parse::Ground,
                Parse::Body => match byte {
                    0x07 => self.finish(&mut signals),
                    0x1b => self.parse = Parse::BodyEscape,
                    0x18 | 0x1a => self.parse = Parse::Ground,
                    _ if self.body.len() + 4 <= MAX_SEQUENCE => self.body.push(byte),
                    _ => self.overflow = true,
                },
                Parse::BodyEscape if byte == b'\\' => self.finish(&mut signals),
                Parse::BodyEscape => self.parse = Parse::Ground,
            }
        }
        signals
    }

    /// Estado agregado: o que mais precisa do usuário vence.
    pub fn summary(&self) -> Option<(AgentState, Option<String>)> {
        let rank = |state| match state {
            AgentState::WaitingApproval => 5,
            AgentState::WaitingInput => 4,
            AgentState::Error => 3,
            AgentState::Working => 2,
            AgentState::Done => 1,
            AgentState::Idle => 0,
        };
        self.records
            .iter()
            .max_by_key(|record| rank(record.state))
            .map(|record| (record.state, record.message.clone()))
    }

    /// Fim do processo ou novo prompt: só `done` e `error` sobrevivem.
    pub fn end_program(&mut self) {
        self.records
            .retain(|r| matches!(r.state, AgentState::Done | AgentState::Error));
    }

    fn finish(&mut self, signals: &mut Vec<Signal>) {
        self.parse = Parse::Ground;
        if self.overflow {
            return;
        }
        let Ok(body) = std::str::from_utf8(&self.body) else {
            return;
        };
        let (code, rest) = body.split_once(';').unwrap_or((body, ""));
        let signal = match code {
            "7501" if rest.trim() == "?" => Some(Signal::Query),
            "7501" => {
                let rest = rest.to_owned();
                self.report(&rest).map(|()| Signal::Changed)
            }
            // `9;4;…` é barra de progresso, não notificação.
            "9" if !rest.starts_with("4;") => notification(rest),
            "777" => rest.strip_prefix("notify;").and_then(|text| {
                let (title, body) = text.split_once(';').unwrap_or((text, ""));
                notification(if body.is_empty() { title } else { body })
            }),
            "133" if rest.starts_with('A') => {
                self.end_program();
                Some(Signal::Changed)
            }
            _ => None,
        };
        signals.extend(signal);
    }

    /// Um relatório inválido é descartado por inteiro (`None`).
    fn report(&mut self, pairs: &str) -> Option<()> {
        let mut state = None;
        let (mut id, mut kind, mut message) = (String::new(), "", None);
        for pair in pairs.split(':') {
            let Some((key, value)) = pair.split_once('=') else {
                continue;
            };
            let (key, value) = (key.trim(), value.trim());
            let valid = value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.,+/=-".contains(&b));
            if key.is_empty() || !valid {
                continue;
            }
            match key {
                "state" => state = Some(value),
                "id" => id = valid_id(value)?,
                "kind" => kind = value,
                "msg" => message = Some(decode(value, 2732, 2048)?),
                "title" => drop(decode(value, 256, 192)?),
                _ => {}
            }
        }
        let state = match state? {
            "idle" => AgentState::Idle,
            "working" => AgentState::Working,
            "done" => AgentState::Done,
            "error" => AgentState::Error,
            "blocked" if kind == "permission" => AgentState::WaitingApproval,
            "blocked" => AgentState::WaitingInput,
            "clear" => {
                let prefix = format!("{id}/");
                self.records
                    .retain(|r| !id.is_empty() && r.id != id && !r.id.starts_with(&prefix));
                self.reported = true;
                return Some(());
            }
            _ => return None,
        };
        self.records.retain(|r| r.id != id);
        if self.records.len() == MAX_RECORDS {
            self.records.pop_front();
        }
        self.records.push_back(Record { id, state, message });
        self.reported = true;
        Some(())
    }
}

fn valid_id(id: &str) -> Option<String> {
    let segment = |s: &str| {
        (1..=32).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.+-".contains(&b))
    };
    let segments: Vec<&str> = id.split('/').collect();
    (id.len() <= 128 && segments.len() <= 8 && segments.iter().all(|s| segment(s)))
        .then(|| id.to_owned())
}

fn decode(value: &str, max_encoded: usize, max_decoded: usize) -> Option<String> {
    use base64::{alphabet::STANDARD, engine::DecodePaddingMode, engine::GeneralPurposeConfig};
    const ENGINE: GeneralPurpose = GeneralPurpose::new(
        &STANDARD,
        GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
    );
    if value.len() > max_encoded {
        return None;
    }
    let text = String::from_utf8(ENGINE.decode(value).ok()?).ok()?;
    (text.len() <= max_decoded && !text.chars().any(char::is_control)).then_some(text)
}

fn notification(text: &str) -> Option<Signal> {
    let text: String = text.chars().filter(|c| !c.is_control()).take(500).collect();
    (!text.trim().is_empty()).then_some(Signal::Notification(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(status: &Status) -> Option<AgentState> {
        status.summary().map(|(state, _)| state)
    }

    #[test]
    fn reads_report_split_across_chunks() {
        let mut status = Status::default();
        assert!(
            status
                .feed(b"x\x1b]7501;state=blocked:kind=perm")
                .is_empty()
        );
        let signals = status.feed(b"ission:msg=QXBwbHk/\x1b\\y");
        assert_eq!(signals, [Signal::Changed]);
        assert_eq!(
            status.summary(),
            Some((AgentState::WaitingApproval, Some("Apply?".into())))
        );
    }

    #[test]
    fn children_and_clear() {
        let mut status = Status::default();
        status.feed(b"\x1b]7501;state=working\x07\x1b]7501;state=blocked:id=a/b\x07");
        assert_eq!(state(&status), Some(AgentState::WaitingInput));
        status.feed(b"\x1b]7501;state=clear:id=a\x07");
        assert_eq!(state(&status), Some(AgentState::Working));
        status.feed(b"\x1b]133;A\x07");
        assert_eq!(state(&status), None);
    }

    #[test]
    fn discards_invalid_reports() {
        let mut status = Status::default();
        status.feed(b"\x1b]7501;state=done\x07");
        // base64 com nova linha, id inválido, estado desconhecido e sequência grande demais
        status.feed(b"\x1b]7501;state=error:msg=YQpi\x07");
        status.feed(b"\x1b]7501;state=error:id=a//b\x07");
        status.feed(b"\x1b]7501;state=paused\x07");
        status.feed(format!("\x1b]7501;state=error:x={}\x07", "a".repeat(5000)).as_bytes());
        assert_eq!(state(&status), Some(AgentState::Done));
    }

    #[test]
    fn notifications_ignore_progress_and_query_is_detected() {
        let mut status = Status::default();
        let signals = status
            .feed(b"\x1b]9;4;1;50\x07\x1b]9;pronto\x07\x1b]777;notify;T;corpo\x07\x1b]7501;?\x07");
        assert_eq!(
            signals,
            [
                Signal::Notification("pronto".into()),
                Signal::Notification("corpo".into()),
                Signal::Query
            ]
        );
    }

    #[test]
    fn osc_9_and_777_notifications_are_sanitized() {
        let mut status = Status::default();
        let signals = status.feed(
            b"\x1b]9;\x07\x1b]9;   \x07\x1b]777;other;T;corpo\x07\x1b]777;notify;S\xc3\xb3 t\xc3\xadtulo\x07\x1b]9;a\x01b\x1b\\",
        );
        assert_eq!(
            signals,
            [
                Signal::Notification("Só título".into()),
                Signal::Notification("ab".into()),
            ]
        );
    }
}
