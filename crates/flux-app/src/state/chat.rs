//! Uma conversa montada a partir do histórico e dos eventos `acp.event`.

use flux_protocol::{ChatAttachment, ChatCommand, ConfigOption, SubagentStatus};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Text(String),
    Thought(String),
    Tool {
        id: String,
        title: String,
        /// Tipo ACP da ação (`read`, `execute`…); vazio se o agente não informa.
        kind: String,
        failed: bool,
    },
    Permission {
        request_id: u64,
        title: String,
        allowed: Option<bool>,
    },
    Error(String),
    /// Mensagem do usuário enviada com o turno em andamento.
    User {
        text: String,
        attachments: Vec<ChatAttachment>,
    },
    /// Aviso do Flux sobre a sessão (não é erro).
    Notice(String),
    /// Desenho feito pelo agente, mostrado no meio da resposta.
    Visual(std::sync::Arc<crate::visual::Drawing>),
}

/// Maior texto que ainda é tratado como aviso de andamento, em caracteres.
const NOTE_MAX_CHARS: usize = 600;

/// Posições dos textos que são só avisos entre ações: vão para o cartão de atividade, e o
/// chat fica com a resposta. Continuam visíveis os textos longos ou formatados e os que
/// antecedem uma pergunta ao usuário.
pub fn progress_notes(items: &[Item]) -> Vec<usize> {
    let mut notes = Vec::new();
    // O que vem depois de cada posição, até o próximo texto.
    let (mut tool_follows, mut question_follows) = (false, false);
    for (at, item) in items.iter().enumerate().rev() {
        match item {
            Item::Tool { title, .. } => {
                tool_follows = true;
                question_follows |= title.contains("ask_question") || title == "AskUserQuestion";
            }
            Item::Text(text) => {
                // Um texto anterior, sem ação no meio, segue o destino do seguinte.
                let follows = tool_follows || notes.last() == Some(&(at + 1));
                if follows && !question_follows && !is_report(text) {
                    notes.push(at);
                }
                (tool_follows, question_follows) = (false, false);
            }
            _ => {}
        }
    }
    notes.reverse();
    notes
}

/// Texto que vale ler por si: longo ou com título, lista, tabela ou bloco de código.
fn is_report(text: &str) -> bool {
    text.chars().count() > NOTE_MAX_CHARS
        || text.lines().any(|line| {
            let line = line.trim_start();
            ["# ", "## ", "### ", "- ", "* ", "1. ", "|", "```"]
                .iter()
                .any(|mark| line.starts_with(mark))
        })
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
    /// Etapas do pedido, como o agente as anunciou por último.
    pub plan: Vec<Step>,
    /// O usuário abriu ou recolheu o cartão, ao contrário do padrão.
    pub steps_flipped: bool,
    /// Resposta chegando: `(item, bytes já à vista)`. O resto aparece no ritmo de `pace`.
    pub reveal: Option<(usize, usize)>,
}

impl Turn {
    /// O trecho do item que já pode aparecer.
    pub fn shown<'a>(&self, at: usize, text: &'a str) -> &'a str {
        match self.reveal {
            Some((item, end)) if item == at => text.get(..end).unwrap_or(text),
            _ => text,
        }
    }

    fn open_text(&self) -> Option<(usize, &str)> {
        let (at, _) = self.reveal?;
        match self.items.get(at)? {
            Item::Text(text) => Some((at, text)),
            _ => None,
        }
    }

    /// Libera mais um trecho, até o fim de uma palavra; `false` quando não há o que soltar.
    fn pace(&mut self) -> bool {
        let Some((at, shown)) = self.reveal else {
            return false;
        };
        let Some((_, text)) = self.open_text() else {
            return false;
        };
        if shown >= text.len() {
            return false;
        }
        // Ritmo base de uma palavra por passo; com fila, acelera para não ficar para trás.
        let mut end = shown + ((text.len() - shown) / 8).max(4);
        end = end.min(text.len());
        while !text.is_char_boundary(end) {
            end += 1;
        }
        let end = text[end..]
            .find(char::is_whitespace)
            .map_or(text.len(), |space| {
                end + space + text[end + space..].chars().next().map_or(0, char::len_utf8)
            });
        self.reveal = Some((at, end));
        true
    }
}

/// Subagente nativo do provedor, identificado por uma chamada de ferramenta ACP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeAgent {
    pub title: String,
    pub model: Option<String>,
    /// `None` quando o turno terminou sem confirmação do resultado nativo.
    pub status: Option<SubagentStatus>,
    pub id: String,
    pub turn: u32,
}

#[derive(Default, Clone)]
pub struct Chat {
    pub turns: Vec<Turn>,
    /// O que o agente pediu para a pessoa abrir ou rodar.
    pub pins: Vec<Pin>,
    pub config_options: Vec<ConfigOption>,
    /// Comandos/skills anunciados pelo agente ACP nesta sessão.
    pub commands: Vec<ChatCommand>,
    /// Subagentes nativos anunciados como `tool_call`/`tool_call_update`.
    pub native_agents: Vec<NativeAgent>,
    /// Janela de contexto atual da sessão (reportada pelo `UsageUpdate` ACP).
    pub context_used: u64,
    pub context_size: u64,
    pub context_cost_usd: Option<f64>,
    /// Primeiro turno da conversa atual; os anteriores ficam recolhidos.
    pub context_from: u32,
    /// Turno com etapas que acabou de terminar ao vivo.
    pub steps_left: Option<(u32, std::time::Instant, bool)>,
    /// Quando o painel de etapas surgiu e quando foi aberto ou recolhido.
    pub steps_shown: Option<std::time::Instant>,
    pub steps_toggled: Option<std::time::Instant>,
    /// Muda a cada novidade, para a rolagem acompanhar.
    pub version: u64,
}

/// Um passo do plano do agente.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct Step {
    pub content: String,
    /// `pending`, `in_progress` ou `completed`.
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    pub kind: String,
    pub value: String,
    pub label: String,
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

const NATIVE_AGENT_TITLE_LIMIT: usize = 80;

fn short_title(raw: &str) -> String {
    let line = raw
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default();
    let clean = line.split_whitespace().collect::<Vec<_>>().join(" ");
    clean.chars().take(NATIVE_AGENT_TITLE_LIMIT).collect()
}

fn clean_model(raw: &str) -> Option<String> {
    let clean: String = raw.trim().chars().take(NATIVE_AGENT_TITLE_LIMIT).collect();
    (!clean.is_empty()).then_some(clean)
}

fn is_foreign_tool(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.contains("flux_delegate_task")
        || lower.contains("flux_delegate")
        || lower.starts_with("mcp__")
        || lower.starts_with("flux_")
}

fn canonical_ident(raw: &str) -> String {
    let mut out = String::new();
    let mut separator = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            separator = false;
        } else if !out.is_empty() && !separator {
            out.push('_');
            separator = true;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    out
}

fn is_native_agent_ident(raw: &str) -> bool {
    if is_foreign_tool(raw) {
        return false;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let head = trimmed
        .split([':', '(', '[', '—', '–', '\n', '\r', '\t'])
        .next()
        .unwrap_or(trimmed)
        .trim();
    let head = head.split(" - ").next().unwrap_or(head).trim();
    matches!(
        canonical_ident(head).as_str(),
        "agent"
            | "task"
            | "subagent"
            | "sub_agent"
            | "spawn_agent"
            | "spawnagent"
            | "spawn_subagent"
            | "spawnsubagent"
            | "run_agent"
            | "runagent"
            | "run_subagent"
            | "runsubagent"
            | "start_agent"
            | "startagent"
            | "launch_agent"
            | "launchagent"
            | "create_agent"
            | "createagent"
    )
}

fn is_native_agent_tool(data: &Value) -> bool {
    let identifiers = [
        data["title"].as_str(),
        data["name"].as_str(),
        data["_meta"]["claudeCode"]["toolName"].as_str(),
    ];
    if identifiers.iter().flatten().any(|raw| is_foreign_tool(raw)) {
        return false;
    }
    if data["_meta"]["jetbrains"]["air"]["subagent"].as_bool() == Some(true) {
        return true;
    }
    identifiers
        .iter()
        .flatten()
        .any(|raw| is_native_agent_ident(raw))
}

fn native_agent_title(data: &Value) -> String {
    if let Some(title) = data["title"]
        .as_str()
        .map(short_title)
        .filter(|title| !title.is_empty())
    {
        return title;
    }
    for candidate in [
        data["name"].as_str(),
        data["_meta"]["claudeCode"]["toolName"].as_str(),
    ] {
        if let Some(title) = candidate.map(short_title).filter(|title| !title.is_empty()) {
            return title;
        }
    }
    "subagent".to_owned()
}

fn native_agent_model(data: &Value) -> Option<String> {
    let input = &data["rawInput"];
    ["model", "modelId", "model_id"]
        .iter()
        .find_map(|key| {
            input
                .get(*key)
                .and_then(Value::as_str)
                .and_then(clean_model)
        })
        .or_else(|| {
            let output = &data["rawOutput"];
            ["resolvedModel", "model"].iter().find_map(|key| {
                output
                    .get(*key)
                    .and_then(Value::as_str)
                    .and_then(clean_model)
            })
        })
        .or_else(|| {
            let response = &data["_meta"]["claudeCode"]["toolResponse"];
            ["resolvedModel", "model"].iter().find_map(|key| {
                response
                    .get(*key)
                    .and_then(Value::as_str)
                    .and_then(clean_model)
            })
        })
}

fn map_state_word(raw: &str) -> Option<SubagentStatus> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "running" | "in_progress" | "inprogress" | "pending" | "queued" | "working"
        | "requires_action" | "async_launched" => Some(SubagentStatus::Working),
        "completed" | "complete" | "done" | "success" | "succeeded" => {
            Some(SubagentStatus::Completed)
        }
        "failed" | "fail" | "error" | "errored" | "not_found" | "notfound" => {
            Some(SubagentStatus::Failed)
        }
        "cancelled" | "canceled" | "interrupted" | "aborted" => Some(SubagentStatus::Cancelled),
        _ => None,
    }
}

fn meta_subagent_status(data: &Value) -> Option<SubagentStatus> {
    let meta = &data["_meta"]["claudeCode"];
    if let Some(state) = meta.get("subagentState") {
        let state = state
            .as_str()
            .or_else(|| state["status"].as_str())
            .or_else(|| state["state"].as_str());
        if let Some(status) = state.and_then(map_state_word) {
            return Some(status);
        }
    }
    if meta
        .get("subagentProgress")
        .is_some_and(|progress| !progress.is_null())
    {
        return Some(SubagentStatus::Working);
    }
    None
}

fn content_announces_async_launch(data: &Value) -> bool {
    data["content"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|item| {
            let text = item["content"]["text"]
                .as_str()
                .or_else(|| item["text"].as_str())
                .unwrap_or_default();
            text.trim_start()
                .to_ascii_lowercase()
                .starts_with("async agent launched")
        })
}

fn agents_state_status(data: &Value) -> Option<SubagentStatus> {
    let states = data["rawInput"]["agentsStates"].as_object()?;
    if states.is_empty() {
        return None;
    }
    let receivers: Vec<&str> = data["rawInput"]["receiverThreadIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut statuses: Vec<SubagentStatus> = if receivers.is_empty() {
        Vec::new()
    } else {
        receivers
            .iter()
            .filter_map(|id| states.get(*id))
            .filter_map(|state| state["status"].as_str().and_then(map_state_word))
            .collect()
    };
    if statuses.is_empty() {
        statuses = states
            .values()
            .filter_map(|state| state["status"].as_str().and_then(map_state_word))
            .collect();
    }
    if statuses.is_empty() {
        return None;
    }
    if statuses.contains(&SubagentStatus::Working) {
        Some(SubagentStatus::Working)
    } else if statuses.contains(&SubagentStatus::Failed) {
        Some(SubagentStatus::Failed)
    } else if statuses.contains(&SubagentStatus::Cancelled) {
        Some(SubagentStatus::Cancelled)
    } else {
        Some(SubagentStatus::Completed)
    }
}

fn internal_work_status(data: &Value) -> Option<SubagentStatus> {
    if let Some(status) = meta_subagent_status(data) {
        return Some(status);
    }
    let raw_output = &data["rawOutput"];
    let response = if raw_output.is_object() {
        raw_output
    } else {
        &data["_meta"]["claudeCode"]["toolResponse"]
    };
    if let Some(status) = response["status"].as_str().and_then(map_state_word) {
        return Some(status);
    }
    if response["isAsync"].as_bool() == Some(true) {
        return Some(SubagentStatus::Working);
    }
    if content_announces_async_launch(data) {
        return Some(SubagentStatus::Working);
    }
    if let Some(status) = agents_state_status(data) {
        return Some(status);
    }
    if data["rawInput"]["run_in_background"].as_bool() == Some(true) {
        return Some(SubagentStatus::Working);
    }
    None
}

fn resolve_native_status(
    current: Option<SubagentStatus>,
    data: &Value,
    initial: bool,
) -> Option<SubagentStatus> {
    match data["status"].as_str().and_then(map_state_word) {
        Some(
            status @ (SubagentStatus::Working | SubagentStatus::Failed | SubagentStatus::Cancelled),
        ) => Some(status),
        Some(SubagentStatus::Completed) => {
            Some(internal_work_status(data).unwrap_or(SubagentStatus::Completed))
        }
        None => meta_subagent_status(data).or(if initial {
            Some(SubagentStatus::Working)
        } else {
            current
        }),
    }
}

impl Chat {
    /// Substitui tudo pelo que o daemon respondeu em `acp.thread_history`.
    pub fn load(&mut self, history: &Value) {
        self.native_agents.clear();
        self.context_from = history["context_from"].as_u64().unwrap_or(0) as u32;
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
        // Conversa longa: o daemon manda só a resposta dos turnos antigos.
        for past in history["turns"].as_array().into_iter().flatten() {
            let Some(answer) = past["answer"].as_str() else {
                continue;
            };
            let number = past["turn"].as_u64().unwrap_or_default() as u32;
            if let Some(turn) = self.turns.iter_mut().find(|t| t.number == number) {
                turn.items.push(Item::Notice(
                    flux_protocol::tr!(
                        "As ações deste turno antigo não são mostradas.",
                        "The actions of this older turn are not shown."
                    )
                    .into(),
                ));
                if !answer.is_empty() {
                    turn.items.push(Item::Text(answer.to_owned()));
                }
            }
        }
        let ended: Vec<u32> = self
            .turns
            .iter()
            .filter(|turn| !turn.running)
            .map(|turn| turn.number)
            .collect();
        for agent in &mut self.native_agents {
            if agent.status == Some(SubagentStatus::Working) && ended.contains(&agent.turn) {
                agent.status = None;
            }
        }
        self.version += 1;
    }

    /// Evento ao vivo: o texto novo entra na fila de `pace`. O histórico usa só `apply`.
    pub fn apply_live(&mut self, kind: &str, number: u32, data: &Value) {
        let open = (kind == "message")
            .then(|| self.turns.iter().find(|t| t.number == number))
            .flatten()
            .map(|turn| match turn.items.last() {
                Some(Item::Text(text)) => (turn.items.len() - 1, text.len()),
                _ => (turn.items.len(), 0),
            });
        let (planned, collapsed) = self
            .turns
            .iter()
            .find(|t| t.number == number)
            .map_or((false, false), |t| (!t.plan.is_empty(), t.steps_flipped));
        self.apply(kind, number, data);
        let now = std::time::Instant::now();
        if kind == "turn_finished" {
            self.steps_left = Some((number, now, collapsed));
        }
        let shows = self
            .turns
            .iter()
            .any(|t| t.number == number && !t.plan.is_empty());
        if kind == "plan" && !planned && shows {
            self.steps_shown = Some(now);
            self.steps_toggled = None;
        }
        if let Some((at, before)) = open
            && let Some(turn) = self.turns.iter_mut().find(|t| t.number == number)
            && turn.reveal.is_none_or(|(item, _)| item != at)
        {
            turn.reveal = Some((at, before));
        }
    }

    /// Avança a escrita das respostas em andamento.
    pub fn pace(&mut self) -> bool {
        let mut moved = false;
        for turn in &mut self.turns {
            moved |= turn.pace();
        }
        if moved {
            self.version += 1;
        }
        moved
    }

    /// Há texto recebido que ainda não apareceu.
    pub fn has_backlog(&self) -> bool {
        self.turns.iter().any(|turn| {
            turn.open_text()
                .is_some_and(|(at, text)| turn.shown(at, text).len() < text.len())
        })
    }

    /// Mostra tudo de uma vez (movimento reduzido).
    pub fn reveal_all(&mut self) {
        self.turns.iter_mut().for_each(|turn| turn.reveal = None);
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
        if kind == "pin" || kind == "unpin" {
            let value = text(&data["value"]);
            // Fixar de novo traz o item para o fim, sem repetir.
            self.pins
                .retain(|pin| pin.value != value || pin.kind != text(&data["kind"]));
            if kind == "pin" {
                self.pins.push(Pin {
                    kind: text(&data["kind"]),
                    value,
                    label: text(&data["label"]),
                });
            }
            self.version += 1;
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
        let native_changed = match kind {
            "tool_call" | "tool_call_update" => self.track_native_agent(number, data),
            "turn_finished" => self.finish_native_agents(number),
            _ => false,
        };
        let Some(turn) = self.turns.iter_mut().find(|t| t.number == number) else {
            if native_changed {
                self.version += 1;
            }
            return;
        };
        self.version += 1;
        match kind {
            "plan" => {
                let steps: Vec<Step> =
                    serde_json::from_value(data["entries"].clone()).unwrap_or_default();
                // Tarefa curta não pede acompanhamento; lista já mostrada segue atualizando.
                if steps.len() >= 3 || !turn.plan.is_empty() {
                    turn.plan = steps;
                }
            }
            "message" => match turn.items.last_mut() {
                Some(Item::Text(open)) => open.push_str(&text(&data["text"])),
                _ => turn.items.push(Item::Text(text(&data["text"]))),
            },
            "thought" => match turn.items.last_mut() {
                Some(Item::Thought(open)) => open.push_str(&text(&data["text"])),
                _ => turn.items.push(Item::Thought(text(&data["text"]))),
            },
            "visual" => turn.items.push(Item::Visual(
                crate::visual::Drawing {
                    title: text(&data["title"]),
                    svg: text(&data["svg"]),
                }
                .into(),
            )),
            // A própria chamada das etapas não é uma ação a mostrar.
            "tool_call" if text(&data["title"]).contains("flux_steps") => {}
            "tool_call" => turn.items.push(Item::Tool {
                id: text(&data["toolCallId"]),
                title: text(&data["title"]),
                kind: text(&data["kind"]),
                failed: data["status"] == "failed",
            }),
            "tool_call_update" => {
                let target = data["toolCallId"].as_str().unwrap_or_default();
                for item in &mut turn.items {
                    if let Item::Tool {
                        id,
                        title,
                        kind,
                        failed,
                    } = item
                        && id == target
                    {
                        if let Some(new) = data["title"].as_str() {
                            *title = new.to_owned();
                        }
                        if let Some(new) = data["kind"].as_str() {
                            *kind = new.to_owned();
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
            "steer" => turn.items.push(Item::User {
                text: text(&data["text"]),
                attachments: serde_json::from_value(data["attachments"].clone())
                    .unwrap_or_default(),
            }),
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
                // Como registro, o cartão nasce recolhido.
                turn.steps_flipped = false;
            }
            _ => {}
        }
    }

    /// Os passos do plano, só enquanto a resposta que os anunciou está em andamento.
    /// O turno em andamento, quando ele tem etapas.
    pub fn running_turn(&self) -> Option<&Turn> {
        self.turns
            .last()
            .filter(|turn| turn.running && !turn.plan.is_empty())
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

    fn track_native_agent(&mut self, number: u32, data: &Value) -> bool {
        let id = text(&data["toolCallId"]);
        if id.trim().is_empty() {
            return false;
        }
        if let Some(agent) = self
            .native_agents
            .iter_mut()
            .find(|agent| agent.id == id && agent.turn == number)
        {
            if let Some(title) = data["title"]
                .as_str()
                .map(short_title)
                .filter(|title| !title.is_empty())
            {
                agent.title = title;
            } else if agent.title.is_empty() {
                let title = native_agent_title(data);
                if !title.is_empty() {
                    agent.title = title;
                }
            }
            if let Some(model) = native_agent_model(data) {
                agent.model = Some(model);
            }
            agent.status = resolve_native_status(agent.status, data, false);
            return true;
        }
        if !is_native_agent_tool(data) {
            return false;
        }
        let title = native_agent_title(data);
        let model = native_agent_model(data);
        let status = resolve_native_status(None, data, true);
        self.native_agents.push(NativeAgent {
            title,
            model,
            status,
            id,
            turn: number,
        });
        true
    }

    fn finish_native_agents(&mut self, number: u32) -> bool {
        let mut changed = false;
        for agent in &mut self.native_agents {
            if agent.turn == number && agent.status == Some(SubagentStatus::Working) {
                agent.status = None;
                changed = true;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    #[core::prelude::v1::test]
    fn steps_stay_with_their_turn_and_short_lists_are_ignored() {
        let entries = |statuses: &[&str]| {
            json!({"entries": statuses
                .iter()
                .map(|status| json!({"content": "passo", "priority": "high", "status": status}))
                .collect::<Vec<_>>()})
        };
        let mut chat = Chat::default();
        chat.apply("turn_started", 1, &json!({"prompt": "corrige"}));
        chat.apply("plan", 1, &entries(&["in_progress", "pending"]));
        assert!(chat.running_turn().is_none());
        chat.apply(
            "plan",
            1,
            &entries(&["completed", "in_progress", "pending"]),
        );
        chat.apply(
            "tool_call",
            1,
            &json!({"toolCallId": "a", "title": "mcp__flux__flux_steps"}),
        );
        assert!(chat.turns[0].items.is_empty());
        assert_eq!(chat.running_turn().unwrap().plan[1].status, "in_progress");
        chat.apply("turn_finished", 1, &json!({}));
        assert!(chat.running_turn().is_none());
        chat.apply("turn_started", 2, &json!({"prompt": "outra"}));
        assert!(chat.turns[1].plan.is_empty());
        assert_eq!(chat.turns[0].plan.len(), 3);
    }

    #[core::prelude::v1::test]
    fn live_text_appears_word_by_word_and_history_does_not() {
        let mut chat = Chat::default();
        chat.apply("turn_started", 1, &json!({"prompt": "oi"}));
        chat.apply_live(
            "message",
            1,
            &json!({"text": "Olá mundo, esta é uma resposta. "}),
        );
        let visible = |chat: &Chat| match &chat.turns[0].items[0] {
            Item::Text(text) => chat.turns[0].shown(0, text).to_owned(),
            _ => panic!("texto"),
        };
        assert_eq!(visible(&chat), "");
        assert!(chat.pace());
        assert_eq!(visible(&chat), "Olá ");
        // Um pedaço novo continua de onde estava.
        chat.apply_live("message", 1, &json!({"text": "Ação concluída."}));
        assert_eq!(visible(&chat), "Olá ");
        while chat.pace() {}
        assert!(!chat.has_backlog());
        assert_eq!(
            visible(&chat),
            "Olá mundo, esta é uma resposta. Ação concluída."
        );

        let mut past = Chat::default();
        past.apply("turn_started", 1, &json!({"prompt": "oi"}));
        past.apply("message", 1, &json!({"text": "Tudo de uma vez."}));
        assert!(!past.has_backlog());
    }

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
                    kind: String::new(),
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

    #[test]
    fn tracks_native_agent_tool_call_and_updates() {
        let mut chat = Chat::default();
        chat.apply("turn_started", 1, &json!({"prompt": "revisar"}));
        chat.apply(
            "tool_call",
            1,
            &json!({
                "toolCallId": "call-1",
                "title": "Task",
                "name": "Task",
                "status": "pending",
                "rawInput": {
                    "description": "Revisar mudanças",
                    "model": "claude-sonnet-4",
                    "prompt": "segredo-do-prompt"
                }
            }),
        );
        assert_eq!(
            chat.native_agents,
            [NativeAgent {
                title: "Task".into(),
                model: Some("claude-sonnet-4".into()),
                status: Some(SubagentStatus::Working),
                id: "call-1".into(),
                turn: 1,
            }]
        );
        assert!(!format!("{:?}", chat.native_agents[0]).contains("segredo-do-prompt"));

        chat.apply(
            "tool_call_update",
            1,
            &json!({
                "toolCallId": "call-1",
                "title": "Revisar mudanças",
                "rawInput": {"model": "claude-sonnet-4-6"}
            }),
        );
        assert_eq!(chat.native_agents[0].title, "Revisar mudanças");
        assert_eq!(
            chat.native_agents[0].model.as_deref(),
            Some("claude-sonnet-4-6")
        );
        assert_eq!(chat.native_agents[0].status, Some(SubagentStatus::Working));

        chat.apply(
            "tool_call_update",
            1,
            &json!({"toolCallId": "call-1", "status": "completed"}),
        );
        assert_eq!(
            chat.native_agents[0].status,
            Some(SubagentStatus::Completed)
        );

        chat.apply(
            "tool_call",
            1,
            &json!({"toolCallId": "call-2", "title": "Agent", "status": "pending"}),
        );
        chat.apply(
            "tool_call_update",
            1,
            &json!({"toolCallId": "call-2", "status": "failed"}),
        );
        assert_eq!(chat.native_agents[1].status, Some(SubagentStatus::Failed));
    }

    #[test]
    fn recognizes_native_agent_titles_and_ignores_ordinary_and_flux_tools() {
        let mut chat = Chat::default();
        chat.apply("turn_started", 1, &json!({"prompt": "teste"}));
        let native = [
            ("n1", "spawn_agent", None),
            ("n2", "spawnAgent: explorar", None),
            ("n3", "Agent", None),
            ("n4", "Task", None),
            ("n5", "Task: revisar diff", None),
            ("n6", "descrição qualquer", Some("Task")),
            ("n7", "spawn_subagent", Some("spawn_subagent")),
        ];
        for (id, title, name) in native {
            let mut data = json!({"toolCallId": id, "title": title});
            if let Some(name) = name {
                data["name"] = json!(name);
            }
            chat.apply("tool_call", 1, &data);
        }
        assert_eq!(chat.native_agents.len(), native.len());
        for (index, (id, _, _)) in native.iter().enumerate() {
            assert_eq!(chat.native_agents[index].id, *id);
            assert_eq!(
                chat.native_agents[index].status,
                Some(SubagentStatus::Working)
            );
        }

        let ignored = [
            ("o1", "Read", Some("Read")),
            ("o2", "Bash", Some("Bash")),
            ("o3", "TaskCreate", Some("TaskCreate")),
            ("o4", "TaskUpdate", Some("TaskUpdate")),
            ("o5", "TaskList", Some("TaskList")),
            ("o6", "TaskOutput", Some("TaskOutput")),
            ("o7", "flux_delegate_task", Some("flux_delegate_task")),
            (
                "o8",
                "flux_delegate_task",
                Some("mcp__flux__flux_delegate_task"),
            ),
            ("o9", "Task: delegar", Some("mcp__flux__flux_delegate_task")),
            ("o10", "wait", Some("wait")),
            ("o11", "send_input", Some("send_input")),
            ("o12", "close_agent", Some("close_agent")),
        ];
        for (id, title, name) in ignored {
            let mut data = json!({"toolCallId": id, "title": title});
            if let Some(name) = name {
                data["name"] = json!(name);
            }
            chat.apply("tool_call", 1, &data);
            chat.apply(
                "tool_call_update",
                1,
                &json!({"toolCallId": id, "status": "completed"}),
            );
        }
        assert_eq!(chat.native_agents.len(), native.len());
    }

    #[test]
    fn native_agent_title_is_short_single_line_and_hides_raw_input() {
        let long = format!("  Revisar   {}\nsegredo-na-linha-2", "x".repeat(120));
        let mut chat = Chat::default();
        chat.apply("turn_started", 1, &json!({"prompt": "p"}));
        chat.apply(
            "tool_call",
            1,
            &json!({
                "toolCallId": "c",
                "title": long,
                "name": "Agent",
                "rawInput": {
                    "model": "gpt-5-codex",
                    "prompt": "não exponha",
                    "description": "não usar"
                }
            }),
        );
        let agent = &chat.native_agents[0];
        assert_eq!(agent.title.chars().count(), NATIVE_AGENT_TITLE_LIMIT);
        assert!(agent.title.starts_with("Revisar "));
        assert!(!agent.title.contains('\n'));
        assert!(!agent.title.contains("segredo"));
        assert_eq!(agent.model.as_deref(), Some("gpt-5-codex"));
        let debug = format!("{agent:?}");
        assert!(!debug.contains("não exponha"));
        assert!(!debug.contains("não usar"));
    }

    #[test]
    fn completed_call_does_not_settle_async_or_running_native_agent() {
        let mut chat = Chat::default();
        chat.apply("turn_started", 1, &json!({"prompt": "p"}));
        chat.apply(
            "tool_call",
            1,
            &json!({
                "toolCallId": "async-1",
                "title": "Agent",
                "name": "Agent",
                "status": "in_progress",
                "rawInput": {
                    "model": "claude-sonnet-4",
                    "run_in_background": true,
                    "prompt": "trabalho"
                }
            }),
        );
        chat.apply(
            "tool_call_update",
            1,
            &json!({
                "toolCallId": "async-1",
                "status": "completed",
                "content": [{
                    "type": "content",
                    "content": {"type": "text", "text": "Async agent launched successfully."}
                }]
            }),
        );
        assert_eq!(chat.native_agents[0].status, Some(SubagentStatus::Working));

        chat.apply(
            "tool_call",
            1,
            &json!({
                "toolCallId": "async-2",
                "title": "Task",
                "name": "Task",
                "status": "pending",
                "rawInput": {"model": "haiku"}
            }),
        );
        chat.apply(
            "tool_call_update",
            1,
            &json!({
                "toolCallId": "async-2",
                "status": "completed",
                "rawOutput": {
                    "status": "async_launched",
                    "isAsync": true,
                    "resolvedModel": "claude-haiku"
                }
            }),
        );
        assert_eq!(chat.native_agents[1].status, Some(SubagentStatus::Working));
        assert_eq!(chat.native_agents[1].model.as_deref(), Some("claude-haiku"));

        chat.apply(
            "tool_call",
            1,
            &json!({
                "toolCallId": "codex-1",
                "title": "spawnAgent",
                "status": "in_progress",
                "rawInput": {
                    "model": "gpt-5-codex",
                    "receiverThreadIds": ["child"],
                    "agentsStates": {"child": {"status": "running"}}
                }
            }),
        );
        chat.apply(
            "tool_call_update",
            1,
            &json!({
                "toolCallId": "codex-1",
                "status": "completed",
                "rawInput": {
                    "model": "gpt-5-codex",
                    "receiverThreadIds": ["child"],
                    "agentsStates": {"child": {"status": "running"}}
                }
            }),
        );
        assert_eq!(chat.native_agents[2].status, Some(SubagentStatus::Working));
        chat.apply(
            "tool_call_update",
            1,
            &json!({
                "toolCallId": "codex-1",
                "status": "completed",
                "rawInput": {
                    "receiverThreadIds": ["child"],
                    "agentsStates": {"child": {"status": "completed"}}
                }
            }),
        );
        assert_eq!(
            chat.native_agents[2].status,
            Some(SubagentStatus::Completed)
        );
    }

    #[test]
    fn turn_end_leaves_native_agent_without_confirmed_result() {
        let mut chat = Chat::default();
        chat.apply("turn_started", 1, &json!({"prompt": "a"}));
        chat.apply(
            "tool_call",
            1,
            &json!({"toolCallId": "open-1", "title": "Agent", "status": "in_progress"}),
        );
        chat.apply("turn_finished", 1, &json!({"status": "completed"}));
        assert_eq!(chat.native_agents[0].status, None);

        chat.apply("turn_started", 2, &json!({"prompt": "b"}));
        chat.apply(
            "tool_call",
            2,
            &json!({"toolCallId": "open-2", "title": "Task", "status": "in_progress"}),
        );
        chat.apply("turn_finished", 2, &json!({"status": "cancelled"}));
        assert_eq!(chat.native_agents[1].status, None);

        chat.apply("turn_started", 3, &json!({"prompt": "c"}));
        chat.apply(
            "tool_call",
            3,
            &json!({"toolCallId": "open-3", "title": "Task", "status": "pending"}),
        );
        chat.apply("turn_finished", 3, &json!({"status": "error"}));
        assert_eq!(chat.native_agents[2].status, None);

        chat.apply("turn_started", 4, &json!({"prompt": "d"}));
        chat.apply(
            "tool_call",
            4,
            &json!({"toolCallId": "done-4", "title": "Task", "status": "pending"}),
        );
        chat.apply(
            "tool_call_update",
            4,
            &json!({"toolCallId": "done-4", "status": "completed"}),
        );
        chat.apply("turn_finished", 4, &json!({"status": "completed"}));
        assert_eq!(
            chat.native_agents[3].status,
            Some(SubagentStatus::Completed)
        );
    }

    #[test]
    fn ignores_native_agent_calls_without_valid_tool_call_id() {
        let mut chat = Chat::default();
        chat.apply("turn_started", 1, &json!({"prompt": "p"}));
        chat.apply("tool_call", 1, &json!({"title": "Agent"}));
        chat.apply("tool_call", 1, &json!({"toolCallId": "", "title": "Task"}));
        chat.apply(
            "tool_call",
            1,
            &json!({"toolCallId": "   ", "title": "spawn_agent"}),
        );
        chat.apply(
            "tool_call_update",
            1,
            &json!({"toolCallId": "", "title": "Agent", "status": "completed"}),
        );
        assert!(chat.native_agents.is_empty());
    }

    #[test]
    fn history_rebuilds_native_agents_and_clears_stale_ones() {
        let mut chat = Chat::default();
        chat.apply(
            "tool_call",
            9,
            &json!({"toolCallId": "stale", "title": "Agent", "status": "in_progress"}),
        );
        assert_eq!(chat.native_agents.len(), 1);

        chat.load(&json!({
            "turns": [
                {"turn": 1, "prompt": "um", "status": "completed"},
                {"turn": 2, "prompt": "dois", "status": "cancelled"},
                {"turn": 3, "prompt": "três", "status": "error"},
                {"turn": 4, "prompt": "quatro", "status": "running"}
            ],
            "events": [
                {
                    "turn": 1,
                    "kind": "tool_call",
                    "data": {
                        "toolCallId": "hist-1",
                        "title": "Agent",
                        "name": "Agent",
                        "status": "in_progress",
                        "rawInput": {"model": "claude-sonnet-4", "prompt": "oculto"}
                    }
                },
                {
                    "turn": 1,
                    "kind": "tool_call_update",
                    "data": {"toolCallId": "hist-1", "title": "Revisar diff"}
                },
                {
                    "turn": 1,
                    "kind": "tool_call_update",
                    "data": {"toolCallId": "hist-1", "status": "completed"}
                },
                {
                    "turn": 2,
                    "kind": "tool_call",
                    "data": {
                        "toolCallId": "hist-2",
                        "title": "spawn_agent",
                        "status": "in_progress",
                        "rawInput": {"model": "gpt-5-codex"}
                    }
                },
                {
                    "turn": 2,
                    "kind": "turn_finished",
                    "data": {"status": "cancelled"}
                },
                {
                    "turn": 3,
                    "kind": "tool_call",
                    "data": {
                        "toolCallId": "hist-3",
                        "title": "Agent",
                        "status": "in_progress",
                        "rawInput": {"model": "sonnet"}
                    }
                },
                {
                    "turn": 4,
                    "kind": "tool_call",
                    "data": {
                        "toolCallId": "hist-4",
                        "title": "Task",
                        "status": "in_progress"
                    }
                }
            ]
        }));
        assert_eq!(
            chat.native_agents,
            [
                NativeAgent {
                    title: "Revisar diff".into(),
                    model: Some("claude-sonnet-4".into()),
                    status: Some(SubagentStatus::Completed),
                    id: "hist-1".into(),
                    turn: 1,
                },
                NativeAgent {
                    title: "spawn_agent".into(),
                    model: Some("gpt-5-codex".into()),
                    status: None,
                    id: "hist-2".into(),
                    turn: 2,
                },
                NativeAgent {
                    title: "Agent".into(),
                    model: Some("sonnet".into()),
                    status: None,
                    id: "hist-3".into(),
                    turn: 3,
                },
                NativeAgent {
                    title: "Task".into(),
                    model: None,
                    status: Some(SubagentStatus::Working),
                    id: "hist-4".into(),
                    turn: 4,
                }
            ]
        );

        chat.load(&json!({"turns": [], "events": []}));
        assert!(chat.native_agents.is_empty());
    }
}

#[cfg(test)]
mod progress_note_tests {
    use super::*;

    fn text(t: &str) -> Item {
        Item::Text(t.into())
    }

    fn tool(title: &str) -> Item {
        Item::Tool {
            id: "1".into(),
            title: title.into(),
            kind: String::new(),
            failed: false,
        }
    }

    #[test]
    fn only_short_updates_before_actions_are_notes() {
        let items = [
            text("Vou olhar."),
            tool("cargo test"),
            text("## Resultado\n\n- tudo certo"),
            tool("git status"),
            text("Escolha o caminho."),
            tool("mcp__flux__flux_ask_question"),
            text("Vou aplicar."),
            Item::Thought("hm".into()),
            tool("Edit"),
            text("Pronto."),
        ];
        assert_eq!(progress_notes(&items), [0, 6]);
    }
}
