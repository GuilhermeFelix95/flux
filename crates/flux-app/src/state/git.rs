//! Ações de Git do card de alterações e a mensagem de commit pedida ao agente.

use std::time::{Duration, Instant};

use flux_protocol::{GitAction, GitFlow, Thread, tr};
use serde_json::{Value, json};

use super::{Request, Store};

/// O pull request muda no GitHub sem nada mudar no disco.
const REFRESH: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Default)]
pub struct GitPanel {
    pub flow: Option<GitFlow>,
    /// Rótulo da ação em andamento.
    pub busy: Option<&'static str>,
    pub error: Option<String>,
    /// Um commit terminou bem: o formulário pode fechar.
    pub committed: bool,
    /// Número do pedido de mensagem em andamento; resposta de outro é ignorada.
    generating: Option<u64>,
    generations: u64,
    /// Mensagem pronta, à espera do campo.
    message: Option<String>,
    fetched: Option<(Instant, usize, usize)>,
    /// Worktree de onde veio `flow`, quando não é a pasta do workspace.
    dir: Option<String>,
}

impl GitPanel {
    /// Relê no próximo passo.
    pub(super) fn refresh(&mut self) {
        self.fetched = None;
    }

    pub fn generating(&self) -> bool {
        self.generating.is_some()
    }

    /// Há um próximo passo mesmo sem arquivo pendente.
    pub fn pending(&self) -> bool {
        if self.busy.is_some() || self.error.is_some() {
            return true;
        }
        let Some(flow) = &self.flow else {
            return false;
        };
        match &flow.pr {
            Some(pr) if pr.state == "OPEN" => true,
            Some(pr) if pr.state == "MERGED" && flow.head.as_deref() == Some(&pr.head) => false,
            _ => flow.ahead > 0,
        }
    }
}

impl Store {
    /// Painel do workspace em foco; `None` enquanto a resposta é de outro.
    pub fn git_panel(&self) -> Option<&GitPanel> {
        self.git.get(&self.focused_workspace()?)
    }

    pub(super) fn poll_git_flow(&mut self) {
        let Some(ws) = self.focused_workspace() else {
            return;
        };
        if !self.connected || !self.ui_privileged {
            return;
        }
        let changes = self.ws_status.changes.len();
        let unpushed = self.ws_status.unpushed_commits;
        let (dir, params) = (self.review_dir(), self.panel_params(&ws));
        let panel = self.git.entry(ws.clone()).or_default();
        if panel.dir != dir {
            panel.dir = dir;
            panel.flow = None;
            panel.fetched = None;
        }
        let fresh = panel
            .fetched
            .is_some_and(|(at, c, u)| at.elapsed() < REFRESH && c == changes && u == unpushed);
        if fresh
            || self
                .pending
                .values()
                .any(|r| matches!(r, Request::GitFlow(_)))
        {
            return;
        }
        panel.fetched = Some((Instant::now(), changes, unpushed));
        self.call(Request::GitFlow(ws.clone()), "workspace.git_flow", params);
    }

    pub fn git_action(&mut self, action: GitAction) {
        let Some(ws) = self.focused_workspace() else {
            return;
        };
        let (dir, mut params) = (self.review_dir(), self.panel_params(&ws));
        let panel = self.git.entry(ws.clone()).or_default();
        // O card ainda é de outra pasta: agir agora seria no lugar errado.
        if panel.busy.is_some() || panel.dir != dir {
            return;
        }
        params["action"] = json!(action);
        panel.error = None;
        panel.busy = Some(match action {
            GitAction::SetIdentity(_) => tr!("Salvando…", "Saving…"),
            GitAction::Commit { .. } => tr!("Fazendo commit…", "Committing…"),
            GitAction::Push => tr!("Enviando…", "Pushing…"),
            GitAction::CreatePr => tr!("Criando PR…", "Creating PR…"),
            GitAction::MergePr { .. } => tr!("Fazendo merge…", "Merging…"),
        });
        let commit = matches!(action, GitAction::Commit { .. });
        self.call(
            Request::GitAction {
                ws: ws.clone(),
                commit,
            },
            "workspace.git_action",
            params,
        );
    }

    pub fn request_git_ci_fix(&mut self, thread: &Thread) {
        if !self.connected
            || !self.ui_privileged
            || self.focused_workspace().as_deref() != Some(thread.workspace_id.as_str())
        {
            return;
        }
        let ws = thread.workspace_id.clone();
        let Some(panel) = self.git.get_mut(&ws).filter(|panel| panel.busy.is_none()) else {
            return;
        };
        let Some(flow) = panel.flow.as_ref() else {
            return;
        };
        let Some(pr) = flow
            .pr
            .as_ref()
            .filter(|pr| pr.state == "OPEN" && pr.checks_failed > 0)
        else {
            return;
        };
        let Some(branch) = flow
            .branch
            .as_ref()
            .filter(|_| flow.head.as_deref() == Some(&pr.head))
        else {
            return;
        };
        let mut params =
            json!({"workspace_id": ws, "number": pr.number, "branch": branch, "head": pr.head});
        if let Some(dir) = &panel.dir {
            params["dir"] = json!(dir);
        }
        panel.busy = Some(tr!("Consultando falhas do CI…", "Checking CI failures…"));
        panel.error = None;
        self.call(
            Request::GitCiPrompt {
                ws,
                thread: thread.id.clone(),
            },
            "workspace.git_ci_prompt",
            params,
        );
    }

    pub(super) fn apply_git_flow(&mut self, ws: &str, result: Value) {
        if let Some(panel) = self.git.get_mut(ws) {
            panel.flow = serde_json::from_value(result).ok();
        }
    }

    pub(super) fn finish_git_action(&mut self, ws: &str, commit: bool, error: Option<&str>) {
        let Some(panel) = self.git.get_mut(ws) else {
            return;
        };
        panel.busy = None;
        panel.error = error.map(str::to_owned);
        panel.committed = commit && error.is_none();
        // Relê já: a ação mudou o que o card oferece.
        panel.fetched = None;
        self.gh.invalidate();
        self.poll_changes();
    }

    /// Pede a mensagem em segundo plano, fora da conversa.
    pub fn request_commit_message(&mut self, ws: &str, thread: &str) {
        let panel = self.git.entry(ws.to_owned()).or_default();
        panel.error = None;
        panel.generations += 1;
        panel.generating = Some(panel.generations);
        let seq = panel.generations;
        self.call(
            Request::CommitMessage {
                ws: ws.to_owned(),
                seq,
            },
            "acp.commit_message",
            json!({"thread_id": thread}),
        );
    }

    /// Abre o login do `gh` num terminal do Flux e liga o Git a essa conta.
    pub fn connect_github(&mut self) {
        #[cfg(windows)]
        let command = vec![
            "cmd".into(),
            "/K".into(),
            "gh auth login --hostname github.com --git-protocol https --web && gh auth setup-git"
                .into(),
        ];
        #[cfg(unix)]
        let command = {
            let script = "gh auth login --hostname github.com --git-protocol https --web \
            && gh auth setup-git && echo && echo 'GitHub connected. You can close this terminal.'; \
            read _";
            vec!["sh".into(), "-c".into(), script.into()]
        };
        self.new_cli_terminal(command, None);
    }

    pub fn refresh_git_flow(&mut self) {
        if let Some(ws) = self.focused_workspace()
            && let Some(panel) = self.git.get_mut(&ws)
        {
            panel.fetched = None;
        }
        self.poll_git_flow();
    }

    pub fn cancel_commit_message(&mut self, ws: &str) {
        if let Some(panel) = self.git.get_mut(ws) {
            panel.generating = None;
        }
    }

    pub(super) fn finish_commit_message(
        &mut self,
        ws: &str,
        seq: u64,
        message: Result<&str, &str>,
    ) {
        let Some(panel) = self.git.get_mut(ws) else {
            return;
        };
        if panel.generating != Some(seq) {
            return;
        }
        panel.generating = None;
        match message {
            Ok(message) => panel.message = Some(message.to_owned()),
            Err(error) => panel.error = Some(error.to_owned()),
        }
    }

    pub fn take_commit_message(&mut self, ws: &str) -> Option<String> {
        self.git.get_mut(ws)?.message.take()
    }

    /// `true` uma única vez depois de um commit bem-sucedido.
    pub fn take_committed(&mut self, ws: &str) -> bool {
        self.git
            .get_mut(ws)
            .is_some_and(|panel| std::mem::take(&mut panel.committed))
    }
}
