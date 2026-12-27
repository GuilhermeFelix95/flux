//! Única ponte com o daemon: transforma respostas e eventos em dados para as views.

mod link;

use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use flux_protocol::{AgentState, Frame, Project, Run, TerminalInfo, Workspace};
use futures::StreamExt;
use gpui_kit::{Context, Task};
use serde_json::{Value, json};

use self::link::{Event, Link};

/// Tela de um terminal visível.
#[derive(Default, Clone)]
pub struct Screen {
    pub lines: Vec<Arc<Vec<Run>>>,
    pub cursor: Option<(u16, u16)>,
    pub alt_screen: bool,
    pub bracketed_paste: bool,
    pub app_cursor: bool,
}

impl Screen {
    fn apply(&mut self, frame: Frame) {
        self.lines.resize(frame.rows.into(), Arc::default());
        for (row, runs) in frame.lines {
            if let Some(line) = self.lines.get_mut(usize::from(row)) {
                *line = Arc::new(runs);
            }
        }
        self.cursor = frame.cursor;
        self.alt_screen = frame.alt_screen;
        self.bracketed_paste = frame.bracketed_paste;
        self.app_cursor = frame.app_cursor;
    }
}

enum Request {
    Projects,
    Workspaces,
    Terminals,
    Attach(String),
    Created,
    AddProject,
    Other,
}

pub struct Store {
    link: Link,
    pending: HashMap<u64, Request>,
    next_id: u64,
    pub connected: bool,
    pub error: Option<String>,
    pub projects: Vec<Project>,
    pub workspaces: Vec<Workspace>,
    pub terminals: Vec<TerminalInfo>,
    pub screens: HashMap<String, Screen>,
    /// `None` mostra os terminais sem workspace.
    pub workspace: Option<String>,
    pub active: Option<String>,
    pub focused: Option<String>,
    pub split: bool,
    sizes: HashMap<String, (u16, u16)>,
    _tasks: [Task<()>; 2],
}

impl Store {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (link, mut events) = Link::start();
        let receive = cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                if this
                    .update(cx, |store, cx| store.on_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |store, _| store.refresh()).is_err() {
                    break;
                }
            }
        });
        Self {
            link,
            pending: HashMap::new(),
            // O hello do cliente usa os primeiros ids.
            next_id: 1000,
            connected: false,
            error: None,
            projects: Vec::new(),
            workspaces: Vec::new(),
            terminals: Vec::new(),
            screens: HashMap::new(),
            workspace: None,
            active: None,
            focused: None,
            split: false,
            sizes: HashMap::new(),
            _tasks: [receive, poll],
        }
    }

    fn call(&mut self, request: Request, method: &str, params: Value) {
        self.next_id += 1;
        self.pending.insert(self.next_id, request);
        self.link.send(
            json!({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params}),
        );
    }

    fn refresh(&mut self) {
        if self.connected {
            self.call(Request::Projects, "project.list", json!({}));
            self.call(Request::Workspaces, "workspace.list", json!({}));
            self.call(Request::Terminals, "terminal.list", json!({}));
        }
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Connected => {
                self.connected = true;
                self.error = None;
                self.refresh();
            }
            Event::Disconnected(error) => {
                self.connected = false;
                self.error = error;
                self.pending.clear();
                self.screens.clear();
                self.sizes.clear();
            }
            Event::Message(message) => self.on_message(message),
        }
        cx.notify();
    }

    fn on_message(&mut self, mut message: Value) {
        if message["method"] == "terminal.grid" {
            if let Ok(frame) = serde_json::from_value::<Frame>(message["params"].take())
                && let Some(screen) = self.screens.get_mut(&frame.id)
            {
                screen.apply(frame);
            }
            return;
        }
        let Some(request) = message["id"]
            .as_u64()
            .and_then(|id| self.pending.remove(&id))
        else {
            return;
        };
        if let Some(error) = message["error"]["message"].as_str() {
            self.error = Some(error.to_owned());
            if let Request::Attach(id) = request {
                self.screens.remove(&id);
            }
            return;
        }
        let result = message["result"].take();
        match request {
            Request::Projects => self.projects = serde_json::from_value(result).unwrap_or_default(),
            Request::Workspaces => {
                self.workspaces = serde_json::from_value(result).unwrap_or_default();
                let known = |id: &String| self.workspaces.iter().any(|w| &w.id == id);
                if !self.workspace.as_ref().is_some_and(known) {
                    self.workspace = self.workspaces.first().map(|w| w.id.clone());
                }
                self.sync_visible();
            }
            Request::Terminals => {
                self.terminals = serde_json::from_value(result).unwrap_or_default();
                self.sync_visible();
            }
            Request::Attach(id) => {
                if let Some(screen) = self.screens.get_mut(&id)
                    && let Ok(frame) = serde_json::from_value(result["frame"].clone())
                {
                    screen.apply(frame);
                }
            }
            Request::Created => {
                if let Ok(info) = serde_json::from_value::<TerminalInfo>(result) {
                    self.active = Some(info.id.clone());
                    self.focused = Some(info.id.clone());
                    self.workspace = info.workspace_id.clone();
                    self.terminals.push(info);
                    self.sync_visible();
                }
            }
            Request::AddProject => {
                self.error = None;
                self.refresh();
            }
            Request::Other => {}
        }
    }

    /// Terminais do workspace selecionado, na ordem das abas.
    pub fn tabs(&self) -> Vec<&TerminalInfo> {
        self.terminals
            .iter()
            .filter(|t| t.workspace_id == self.workspace)
            .collect()
    }

    pub fn visible(&self) -> Vec<String> {
        let tabs = self.tabs();
        let mut visible: Vec<String> = self
            .active
            .iter()
            .filter(|id| tabs.iter().any(|t| &&t.id == id))
            .cloned()
            .collect();
        if self.split
            && let Some(other) = tabs.iter().find(|t| Some(&t.id) != self.active.as_ref())
        {
            visible.push(other.id.clone());
        }
        visible
    }

    /// Mantém uma assinatura de células apenas para o que está na tela.
    fn sync_visible(&mut self) {
        let tabs = self.tabs();
        if !tabs.iter().any(|t| Some(&t.id) == self.active.as_ref()) {
            self.active = tabs.first().map(|t| t.id.clone());
        }
        let visible = self.visible();
        if !self.focused.as_ref().is_some_and(|id| visible.contains(id)) {
            self.focused = visible.first().cloned();
        }
        let hidden: Vec<String> = self
            .screens
            .keys()
            .filter(|id| !visible.contains(id))
            .cloned()
            .collect();
        for id in hidden {
            self.screens.remove(&id);
            self.sizes.remove(&id);
            self.call(Request::Other, "terminal.detach", json!({"id": id}));
        }
        for id in visible {
            if !self.screens.contains_key(&id) {
                self.screens.insert(id.clone(), Screen::default());
                let params = json!({"id": id, "grid": true});
                self.call(Request::Attach(id), "terminal.attach", params);
            }
        }
    }

    pub fn select_workspace(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.workspace = id;
        self.sync_visible();
        cx.notify();
    }

    pub fn select_terminal(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(terminal) = self.terminals.iter().find(|t| t.id == id) {
            self.workspace = terminal.workspace_id.clone();
            if !self.visible().iter().any(|v| v == id) {
                self.active = Some(id.to_owned());
            }
            self.focused = Some(id.to_owned());
            self.sync_visible();
            cx.notify();
        }
    }

    pub fn new_terminal(&mut self) {
        let params = json!({"workspace_id": self.workspace});
        self.call(Request::Created, "terminal.create", params);
    }

    pub fn close_terminal(&mut self, id: &str, cx: &mut Context<Self>) {
        self.call(Request::Other, "terminal.kill", json!({"id": id}));
        self.terminals.retain(|t| t.id != id);
        self.sync_visible();
        cx.notify();
    }

    pub fn toggle_split(&mut self, cx: &mut Context<Self>) {
        self.split = !self.split;
        if self.split && self.tabs().len() < 2 {
            self.new_terminal();
        }
        self.sync_visible();
        cx.notify();
    }

    pub fn add_project(&mut self, path: PathBuf) {
        self.call(Request::AddProject, "project.add", json!({"path": path}));
    }

    pub fn input(&mut self, id: &str, bytes: &[u8]) {
        let exited = self
            .terminals
            .iter()
            .any(|t| t.id == id && t.exit_code.is_some());
        if !exited {
            let params = json!({"id": id, "data": BASE64.encode(bytes)});
            self.call(Request::Other, "terminal.input", params);
        }
    }

    pub fn scroll(&mut self, id: &str, lines: i32) {
        let params = json!({"id": id, "lines": lines});
        self.call(Request::Other, "terminal.scroll", params);
    }

    /// Chamado pelo desenho: só envia quando o tamanho muda.
    pub fn resize(&mut self, id: &str, cols: u16, rows: u16) {
        if self.sizes.insert(id.to_owned(), (cols, rows)) != Some((cols, rows)) {
            let params = json!({"id": id, "cols": cols, "rows": rows});
            self.call(Request::Other, "terminal.resize", params);
        }
    }

    /// Estado mais urgente entre os terminais do workspace.
    pub fn workspace_state(&self, id: &str) -> AgentState {
        most_urgent(
            self.terminals
                .iter()
                .filter(|t| t.workspace_id.as_deref() == Some(id))
                .map(|t| t.state),
        )
    }

    /// Estados que pedem a atenção do usuário.
    pub fn inbox(&self) -> impl Iterator<Item = &TerminalInfo> {
        self.terminals.iter().filter(|t| {
            matches!(
                t.state,
                AgentState::WaitingApproval
                    | AgentState::WaitingInput
                    | AgentState::Error
                    | AgentState::Done
            )
        })
    }
}

fn most_urgent(states: impl Iterator<Item = AgentState>) -> AgentState {
    let rank = |state: &AgentState| match state {
        AgentState::Idle => 0,
        AgentState::Done => 1,
        AgentState::Working => 2,
        AgentState::Error => 3,
        AgentState::WaitingApproval | AgentState::WaitingInput => 4,
    };
    states.max_by_key(rank).unwrap_or(AgentState::Idle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_shows_the_most_urgent_state() {
        use AgentState::*;
        assert_eq!(most_urgent([].into_iter()), Idle);
        assert_eq!(most_urgent([Done, Working, Idle].into_iter()), Working);
        assert_eq!(
            most_urgent([Working, WaitingInput, Error].into_iter()),
            WaitingInput
        );
    }
}
