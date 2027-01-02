//! Estado da aba GitHub: o que está aberto, quando consultar de novo e os avisos
//! sobre os PRs do usuário.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use flux_protocol::{
    GitCheckState, GithubAction, GithubEvent, GithubIssue, GithubOverview, GithubPull, GithubRun,
    GithubWatchItem, PluginNotification, github_events, tr, trf,
};
use serde_json::{Value, json};

use super::{Request, Store};
use crate::blocks::review::{DiffRow, parse_unified_diff};

/// Com algo rodando a tela acompanha de perto; parada, poupa o limite da API.
const LIVE: Duration = Duration::from_secs(5);
const IDLE: Duration = Duration::from_secs(30);
const WATCH: Duration = Duration::from_secs(90);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GithubTab {
    #[default]
    Pulls,
    Issues,
    Actions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GithubSub {
    #[default]
    Summary,
    Commits,
    Files,
    Conversation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GithubView {
    #[default]
    List,
    Pull(u64),
    Issue(u64),
    Run(u64),
}

#[derive(Debug, Clone)]
pub enum GithubDetail {
    Pull(Arc<GithubPull>),
    Issue(Arc<GithubIssue>),
    Run(Arc<GithubRun>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubReviewCard {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub author: String,
    pub branch: String,
    pub base: String,
    pub head: String,
    pub url: String,
    pub draft: bool,
    pub mergeable: String,
}

#[derive(Debug, Clone)]
pub struct GithubPrefill {
    pub thread: String,
    pub text: String,
    /// `true` envia direto para o agente; `false` só preenche o campo.
    pub auto_send: bool,
    /// Card de decisão nativo exibido no chat após iniciar a revisão do PR.
    pub review_card: Option<GithubReviewCard>,
}

#[derive(Debug, Default)]
pub struct GithubPanel {
    /// A aba está na tela.
    pub visible: bool,
    /// Workspace e pasta de onde veio a lista.
    source: Option<(String, Option<String>)>,
    pub overview: Option<Arc<GithubOverview>>,
    pub tab: GithubTab,
    pub view: GithubView,
    pub sub: GithubSub,
    pub detail: Option<GithubDetail>,
    /// Diff do PR aberto e o commit a que pertence.
    pub diff: Option<(String, Arc<Vec<DiffRow>>)>,
    /// Log de cada job concluído que o usuário abriu; `None` enquanto carrega.
    pub logs: HashMap<u64, Option<Arc<String>>>,
    pub open_job: Option<u64>,
    pub error: Option<String>,
    /// Ação em andamento.
    pub busy: Option<&'static str>,
    /// Última ação disparada pelo usuário (para atualização otimista ao concluir).
    last_action: Option<GithubAction>,
    /// A última ação de texto deu certo: o campo pode ser limpo.
    pub sent: bool,
    /// Houve novidade num PR do usuário com a aba fechada.
    pub unseen: bool,
    /// Pedido retornado do daemon para o campo da conversa (ou envio direto).
    pub prefill: Option<GithubPrefill>,
    /// Solicitações pendentes para reconsultar logo que o request em voo voltar.
    refresh_overview_pending: bool,
    refresh_detail_pending: bool,
    /// Exibe ou recolhe a seção de PRs abertos já aprovados na lista.
    pub show_approved: bool,
    /// Cards nativos de decisão de PR por conversa.
    pub review_cards: HashMap<String, Vec<GithubReviewCard>>,
    /// Metadados temporários enquanto `github.prompt` responde.
    pending_prompt_meta: Option<(bool, Option<GithubReviewCard>)>,
    fetched: Option<Instant>,
    detail_fetched: Option<Instant>,
    watched: Option<Vec<GithubWatchItem>>,
    watched_at: Option<Instant>,
}

impl GithubPanel {
    pub fn repo(&self) -> Option<&str> {
        Some(&self.overview.as_ref()?.repo.as_ref()?.slug)
    }

    /// Algo em andamento no que está na tela.
    pub fn running(&self) -> bool {
        let live = |state| matches!(state, GitCheckState::Running | GitCheckState::Queued);
        match &self.detail {
            Some(GithubDetail::Pull(pr)) => pr.checks.iter().any(|c| live(c.state)),
            Some(GithubDetail::Run(run)) => live(run.item.state),
            Some(GithubDetail::Issue(_)) => false,
            None => self.overview.as_ref().is_some_and(|o| {
                o.open.iter().filter_map(|p| p.checks).any(live)
                    || o.runs.iter().any(|r| live(r.state))
            }),
        }
    }

    fn interval(&self) -> Duration {
        if self.running() { LIVE } else { IDLE }
    }

    /// Algo mudou do lado de cá: consultar no próximo passo.
    pub fn invalidate(&mut self) {
        self.fetched = None;
        self.detail_fetched = None;
        self.watched_at = None;
    }
}

fn due(at: Option<Instant>, interval: Duration) -> bool {
    at.is_none_or(|at| at.elapsed() >= interval)
}

fn event_text(event: GithubEvent) -> (&'static str, &'static str) {
    match event {
        GithubEvent::CiFailed => (tr!("CI falhou", "CI failed"), "error"),
        GithubEvent::Reviewed => (tr!("Novo review", "New review"), "info"),
        GithubEvent::ChangesRequested => (tr!("Mudanças pedidas", "Changes requested"), "warn"),
        GithubEvent::Approved => (tr!("PR aprovado", "PR approved"), "success"),
        GithubEvent::Merged => (tr!("PR mesclado", "PR merged"), "success"),
    }
}

impl Store {
    fn github_ready(&self) -> bool {
        self.connected && self.ui_privileged
    }

    fn waiting(&self, matches: impl Fn(&Request) -> bool) -> bool {
        self.pending.values().any(matches)
    }

    pub fn set_github_visible(&mut self, visible: bool) {
        if self.gh.visible == visible {
            return;
        }
        self.gh.visible = visible;
        if visible {
            self.gh.unseen = false;
            self.poll_github();
        }
    }

    /// Troca de workspace troca de repositório: volta para a lista.
    fn sync_github_source(&mut self) -> Option<String> {
        let ws = self.focused_workspace()?;
        let source = (ws.clone(), self.review_dir());
        if self.gh.source.as_ref() != Some(&source) {
            let same_ws = self.gh.source.as_ref().is_some_and(|(old, _)| *old == ws);
            self.gh.source = Some(source);
            self.gh.fetched = None;
            // A pasta do agente aparece depois do primeiro status; o repositório é o mesmo.
            if !same_ws {
                self.gh.overview = None;
                self.gh.error = None;
                self.close_github_detail();
            }
        }
        Some(ws)
    }

    pub fn poll_github(&mut self) {
        if !self.github_ready() {
            return;
        }
        if due(self.gh.watched_at, WATCH) && !self.waiting(|r| matches!(r, Request::GhWatch)) {
            self.gh.watched_at = Some(Instant::now());
            self.call(Request::GhWatch, "github.watch", json!({}));
        }
        let has_review_cards = self.focused.as_deref().is_some_and(|id| {
            self.gh
                .review_cards
                .get(id)
                .is_some_and(|cards| !cards.is_empty())
        });
        if !self.gh.visible && !has_review_cards {
            return;
        }
        let Some(ws) = self.sync_github_source() else {
            return;
        };
        // Em um detalhe a lista fica ao fundo: atualiza devagar.
        let list_interval = if self.gh.view == GithubView::List {
            self.gh.interval()
        } else {
            IDLE
        };
        if due(self.gh.fetched, list_interval)
            && !self.waiting(|r| matches!(r, Request::GhOverview(_)))
        {
            self.gh.fetched = Some(Instant::now());
            let mut params = self.panel_params(&ws);
            if let Some(repo) = self.gh.overview.as_ref().and_then(|o| o.repo.as_ref()) {
                params["known"] = json!(repo);
            }
            self.call(Request::GhOverview(ws), "github.overview", params);
        }
        if self.gh.visible
            && self.gh.view != GithubView::List
            && due(self.gh.detail_fetched, self.gh.interval())
            && !self.waiting(|r| matches!(r, Request::GhDetail(_)))
        {
            self.fetch_github_detail();
        }
    }

    fn github_params(&self) -> Option<Value> {
        Some(json!({"repo": self.gh.repo()?}))
    }

    fn fetch_github_detail(&mut self) {
        let Some(mut params) = self.github_params() else {
            return;
        };
        let (method, number) = match self.gh.view {
            GithubView::List => return,
            GithubView::Pull(n) => ("github.pull", n),
            GithubView::Issue(n) => ("github.issue", n),
            GithubView::Run(n) => ("github.run", n),
        };
        params["number"] = json!(number);
        self.gh.detail_fetched = Some(Instant::now());
        self.call(Request::GhDetail(self.gh.view), method, params);
    }

    fn close_github_detail(&mut self) {
        self.gh.view = GithubView::List;
        self.gh.sub = GithubSub::Summary;
        self.gh.detail = None;
        self.gh.diff = None;
        self.gh.logs.clear();
        self.gh.open_job = None;
        self.gh.detail_fetched = None;
    }

    pub fn open_github(&mut self, view: GithubView) {
        self.close_github_detail();
        self.gh.view = view;
        self.gh.error = None;
        self.gh.tab = match view {
            GithubView::List => self.gh.tab,
            GithubView::Pull(_) => GithubTab::Pulls,
            GithubView::Issue(_) => GithubTab::Issues,
            GithubView::Run(_) => GithubTab::Actions,
        };
        self.fetch_github_detail();
    }

    pub fn set_github_tab(&mut self, tab: GithubTab) {
        self.close_github_detail();
        self.gh.tab = tab;
        self.gh.error = None;
    }

    pub fn set_github_sub(&mut self, sub: GithubSub) {
        self.gh.sub = sub;
        if sub == GithubSub::Files {
            self.fetch_github_diff();
        }
    }

    pub fn refresh_github(&mut self) {
        self.gh.invalidate();
        self.gh.error = None;
        self.poll_github();
    }

    fn fetch_github_diff(&mut self) {
        let Some(GithubDetail::Pull(pr)) = &self.gh.detail else {
            return;
        };
        let (number, head) = (pr.number, pr.head.clone());
        if self.gh.diff.as_ref().is_some_and(|(at, _)| *at == head)
            || self.waiting(|r| matches!(r, Request::GhDiff(..)))
        {
            return;
        }
        let Some(mut params) = self.github_params() else {
            return;
        };
        params["number"] = json!(number);
        self.call(Request::GhDiff(number, head), "github.diff", params);
    }

    /// Abre ou fecha um job; o log só existe depois que ele termina.
    pub fn toggle_github_job(&mut self, job: u64, finished: bool) {
        if self.gh.open_job == Some(job) {
            self.gh.open_job = None;
            return;
        }
        self.gh.open_job = Some(job);
        if !finished || self.gh.logs.contains_key(&job) {
            return;
        }
        let Some(mut params) = self.github_params() else {
            return;
        };
        params["number"] = json!(job);
        self.gh.logs.insert(job, None);
        self.call(Request::GhLog(job), "github.log", params);
    }

    /// Escrita no GitHub; só é chamada por um clique do usuário.
    pub fn github_action(&mut self, action: GithubAction) {
        if !self.github_ready() || self.gh.busy.is_some() {
            return;
        }
        let Some(mut params) = self.github_params() else {
            return;
        };
        self.gh.error = None;
        self.gh.sent = false;
        self.gh.busy = Some(match &action {
            GithubAction::Merge { .. } => tr!("Fazendo merge…", "Merging…"),
            GithubAction::Review { .. } => tr!("Enviando review…", "Sending review…"),
            GithubAction::Comment { .. } => tr!("Comentando…", "Commenting…"),
            GithubAction::Close { .. } => tr!("Fechando…", "Closing…"),
            GithubAction::Reopen { .. } => tr!("Reabrindo…", "Reopening…"),
            GithubAction::Rerun { .. } => tr!("Reexecutando…", "Re-running…"),
        });
        self.gh.last_action = Some(action.clone());
        params["action"] = json!(action);
        self.call(Request::GhAction, "github.action", params);
    }

    /// Conversa que recebe os pedidos: a em foco ou a última do workspace.
    pub fn github_thread(&self) -> Option<String> {
        let ws = self.focused_workspace()?;
        let mine = |id: &str| {
            self.threads
                .iter()
                .any(|t| t.id == id && t.workspace_id == ws)
        };
        self.focused.clone().filter(|id| mine(id)).or_else(|| {
            self.threads
                .iter()
                .rev()
                .find(|t| t.workspace_id == ws)
                .map(|t| t.id.clone())
        })
    }

    /// `kind` é `ci`, `review`, `conflict`, `run`, `review_pr`, `quote_pr`,
    /// `analyze_issue` ou `quote_issue`.
    pub fn github_send(&mut self, kind: &str, number: u64) {
        self.github_send_mode(kind, number, false, None);
    }

    pub fn github_send_mode(
        &mut self,
        kind: &str,
        number: u64,
        auto_send: bool,
        review_card: Option<GithubReviewCard>,
    ) {
        let Some(mut params) = self.github_params() else {
            return;
        };
        let Some(thread) = self.github_thread() else {
            self.gh.error = Some(
                tr!(
                    "Abra uma conversa neste projeto para enviar ao agente.",
                    "Open a conversation in this project to send to the agent."
                )
                .into(),
            );
            return;
        };
        params["kind"] = json!(kind);
        params[if kind == "run" { "run" } else { "number" }] = json!(number);
        self.gh.error = None;
        self.gh.pending_prompt_meta = Some((auto_send, review_card));
        self.call(Request::GhPrompt(thread), "github.prompt", params);
    }

    pub fn add_github_review_card(&mut self, thread: &str, card: GithubReviewCard) {
        let cards = self.gh.review_cards.entry(thread.to_owned()).or_default();
        if let Some(existing) = cards
            .iter_mut()
            .find(|c| c.repo == card.repo && c.number == card.number)
        {
            *existing = card;
        } else {
            cards.push(card);
        }
    }

    pub fn dismiss_github_review_card(&mut self, thread: &str, number: u64) {
        if let Some(cards) = self.gh.review_cards.get_mut(thread) {
            cards.retain(|c| c.number != number);
            if cards.is_empty() {
                self.gh.review_cards.remove(thread);
            }
        }
    }

    pub(super) fn apply_github_overview(&mut self, ws: &str, result: Value) {
        if self.gh.source.as_ref().is_none_or(|(old, _)| old != ws) {
            return;
        }
        match serde_json::from_value::<GithubOverview>(result) {
            Ok(overview) => {
                self.gh.overview = Some(Arc::new(overview));
                if self.gh.view == GithubView::List {
                    self.gh.error = None;
                }
            }
            Err(error) => self.gh.error = Some(error.to_string()),
        }
        // Detalhe pedido antes de se saber qual é o repositório.
        if self.gh.visible && self.gh.view != GithubView::List && self.gh.detail_fetched.is_none() {
            self.fetch_github_detail();
        }
        if self.gh.refresh_overview_pending {
            self.gh.refresh_overview_pending = false;
            self.gh.fetched = None;
            self.poll_github();
        }
    }

    pub(super) fn apply_github_detail(&mut self, view: GithubView, result: Value) {
        if self.gh.view != view {
            return;
        }
        let parsed = match view {
            GithubView::List => return,
            GithubView::Pull(_) => {
                serde_json::from_value(result).map(|v| GithubDetail::Pull(Arc::new(v)))
            }
            GithubView::Issue(_) => {
                serde_json::from_value(result).map(|v| GithubDetail::Issue(Arc::new(v)))
            }
            GithubView::Run(_) => {
                serde_json::from_value(result).map(|v| GithubDetail::Run(Arc::new(v)))
            }
        };
        match parsed {
            Ok(detail) => self.gh.detail = Some(detail),
            Err(error) => self.gh.error = Some(error.to_string()),
        }
        if self.gh.sub == GithubSub::Files {
            self.fetch_github_diff();
        }
        if self.gh.refresh_detail_pending {
            self.gh.refresh_detail_pending = false;
            self.gh.detail_fetched = None;
            self.poll_github();
        }
    }

    pub(super) fn apply_github_diff(&mut self, number: u64, head: String, result: Value) {
        if self.gh.view != GithubView::Pull(number) {
            return;
        }
        let rows = parse_unified_diff(result["patch"].as_str().unwrap_or_default());
        self.gh.diff = Some((head, Arc::new(rows)));
    }

    pub(super) fn apply_github_log(&mut self, job: u64, result: Result<Value, &str>) {
        let text = match result {
            Ok(value) => value["log"].as_str().unwrap_or_default().to_owned(),
            Err(error) => error.to_owned(),
        };
        if let Some(log) = self.gh.logs.get_mut(&job) {
            *log = Some(Arc::new(text));
        }
    }

    pub(super) fn finish_github_action(&mut self, error: Option<&str>) {
        self.gh.busy = None;
        let action = self.gh.last_action.take();
        self.gh.error = error.map(str::to_owned);
        self.gh.sent = error.is_none();
        if error.is_none()
            && let Some(action) = action
        {
            self.apply_optimistic_github_action(&action);
        }
        // A ação mudou o que a tela e o card de alterações mostram ("hot reload").
        self.gh.fetched = None;
        self.gh.detail_fetched = None;
        self.gh.logs.clear();
        self.gh.open_job = None;
        if self.waiting(|r| matches!(r, Request::GhOverview(_))) {
            self.gh.refresh_overview_pending = true;
        }
        if self.waiting(|r| matches!(r, Request::GhDetail(_))) {
            self.gh.refresh_detail_pending = true;
        }
        for panel in self.git.values_mut() {
            panel.refresh();
        }
        self.poll_github();
    }

    /// Atualiza imediatamente a lista/detalhe local ao concluir aprovação, merge ou fechamento,
    /// sem esperar o próximo ciclo de consulta do `gh`.
    fn apply_optimistic_github_action(&mut self, action: &GithubAction) {
        match action {
            GithubAction::Review { number, event, .. } => {
                let review = match event.as_str() {
                    "APPROVE" => "APPROVED",
                    "REQUEST_CHANGES" => "CHANGES_REQUESTED",
                    _ => return,
                };
                if let Some(overview) = self.gh.overview.as_mut() {
                    let next = Arc::make_mut(overview);
                    if let Some(item) = next.open.iter_mut().find(|p| p.number == *number) {
                        item.review = review.to_owned();
                    }
                }
            }
            GithubAction::Merge { number, .. } => {
                if let Some(overview) = self.gh.overview.as_mut() {
                    let next = Arc::make_mut(overview);
                    if let Some(pos) = next.open.iter().position(|p| p.number == *number) {
                        let mut item = next.open.remove(pos);
                        item.state = "MERGED".to_owned();
                        next.merged.insert(0, item);
                    }
                }
                if let Some(GithubDetail::Pull(pr)) = self.gh.detail.as_mut()
                    && pr.number == *number
                {
                    let next = Arc::make_mut(pr);
                    next.state = "MERGED".to_owned();
                }
            }
            GithubAction::Close { number, issue } => {
                if *issue {
                    if let Some(overview) = self.gh.overview.as_mut() {
                        Arc::make_mut(overview)
                            .issues
                            .retain(|it| it.number != *number);
                    }
                    if let Some(GithubDetail::Issue(it)) = self.gh.detail.as_mut()
                        && it.number == *number
                    {
                        Arc::make_mut(it).state = "CLOSED".to_owned();
                    }
                } else {
                    if let Some(overview) = self.gh.overview.as_mut() {
                        Arc::make_mut(overview).open.retain(|p| p.number != *number);
                    }
                    if let Some(GithubDetail::Pull(pr)) = self.gh.detail.as_mut()
                        && pr.number == *number
                    {
                        Arc::make_mut(pr).state = "CLOSED".to_owned();
                    }
                }
            }
            GithubAction::Reopen { number, issue } => {
                if *issue {
                    if let Some(GithubDetail::Issue(it)) = self.gh.detail.as_mut()
                        && it.number == *number
                    {
                        Arc::make_mut(it).state = "OPEN".to_owned();
                    }
                } else if let Some(GithubDetail::Pull(pr)) = self.gh.detail.as_mut()
                    && pr.number == *number
                {
                    Arc::make_mut(pr).state = "OPEN".to_owned();
                }
            }
            _ => {}
        }
    }

    pub(super) fn apply_github_prompt(&mut self, thread: String, result: Value) {
        let (auto_send, review_card) = self.gh.pending_prompt_meta.take().unwrap_or((false, None));
        if let Some(prompt) = result["prompt"].as_str() {
            self.gh.prefill = Some(GithubPrefill {
                thread,
                text: prompt.to_owned(),
                auto_send,
                review_card,
            });
        }
    }

    pub(super) fn apply_github_watch(&mut self, result: Value) {
        let Ok(now) = serde_json::from_value::<Vec<GithubWatchItem>>(result) else {
            return;
        };
        if let Some(before) = &self.gh.watched {
            let events: Vec<_> = github_events(before, &now)
                .into_iter()
                .map(|(item, event)| {
                    let (title, level) = event_text(event);
                    let (number, repo) = (item.number, &item.repo);
                    PluginNotification {
                        id: format!("github:{repo}:{number}:{event:?}"),
                        plugin_id: "github".into(),
                        title: trf!("{title} no #{number}", "{title} on #{number}"),
                        body: Some(format!("{repo} · {}", item.title)),
                        level: level.into(),
                        workspace_id: None,
                    }
                })
                .collect();
            if !events.is_empty() {
                self.gh.unseen = !self.gh.visible;
                self.gh.fetched = None;
                self.call(Request::Other, "github.alert", json!({}));
                for event in events {
                    self.push_plugin_notification(event);
                }
            }
        }
        self.gh.watched = Some(now);
    }
}
