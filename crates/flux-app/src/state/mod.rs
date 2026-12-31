//! Única ponte com o daemon: transforma respostas e eventos em dados para as views.

pub(crate) mod browser;
pub mod browser_data;
mod chat;
pub mod dock;
pub mod editor;
pub mod git;
mod link;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use flux_protocol::{
    AgentState, AttentionItem, AttentionKind, ChatAttachment, ChatCommand, ConfigOption,
    CredentialRequest, CredentialResponse, CredentialStatus, FileContent, FileWriteResult,
    FollowupTask, Frame, MAX_EDITOR_FILE_BYTES, MemoryEntry, MemoryScope, OfficialPlugin,
    OrchestratorSpec, PluginBlockInstance, PluginInfo, PluginKeybindingSpec, PluginNotification,
    PluginState, PluginStatusItem, Project, Provider, ProviderUsage, QuestionRequest,
    QuestionResponse, QueuedPrompt, Run, SlotKind, SubagentInfo, TerminalInfo, Thread,
    VaultApprovalRequest, VaultAuditEntry, VaultBackendState, VaultBackendStatus, VaultEntry,
    VaultPolicy, Workspace, WorkspaceStatus, WorktreeApprovalRequest, tr, trf,
};
use futures::StreamExt;
use gpui_kit::{ClipboardItem, Context, Task};
use serde_json::{Value, json};

use crate::blocks::review::{DiffRow, parse_unified_diff};

pub use self::chat::{Chat, Item, Turn, format_compact_tokens, visible_items};
pub use self::editor::{DraftStatus, FileConflict, FileDraft, simple_line_diff, suggest_copy_path};
use self::link::{Event, Link};

/// Célula sob o mouse: coluna, linha (pode sair da tela) e metade direita.
pub type CellAt = (u16, i32, bool);

/// Arraste de seleção em andamento.
struct Selecting {
    id: String,
    at: CellAt,
}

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

#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct ReserveChoice {
    pub provider: Option<String>,
    pub model: Option<String>,
    /// `"app"`, `"config"` ou nenhuma escolha ainda.
    pub source: Option<String>,
}

enum Request {
    /// Texto selecionado num terminal, a caminho da área de transferência.
    Selection,
    Attention,
    Projects,
    Workspaces,
    Terminals(u64),
    Attach(String),
    Created,
    LoginTerminal,
    SidebarTerminal(String, u64),
    AddProject,
    Providers,
    Reserve,
    Skills,
    Usage,
    AccountAdded,
    Threads,
    ThreadCreated,
    AssistantThreadCreated,
    NewSession(String),
    /// Bot criado pela tela, com o bicho escolhido.
    BotCreated(String),
    BotThreads,
    PendingQuestions,
    PendingCredentials,
    PendingWorktrees,
    Followups,
    Subagents,
    History(String),
    SetProvider(String),
    SubagentOpened,
    Diff(String, u32),
    Reverted,
    Rewound(String),
    /// Workspace consultado; respostas de outro são descartadas.
    WsStatus(String),
    CommitMessage {
        ws: String,
        seq: u64,
    },
    GitFlow(String),
    GitCiPrompt {
        ws: String,
        thread: String,
    },
    GitAction {
        ws: String,
        commit: bool,
    },
    WsFiles,
    /// Arquivo filtrado e sequência: só a resposta mais nova vale.
    WsDiff(Option<String>, u64),
    WsFile(String, String, u64),
    WsFileWrite {
        ws: String,
        orig_path: String,
        target_path: String,
        save_id: u64,
        create_new: bool,
    },
    WsCreated,
    WsSwitched(String),
    WsRemoved,
    Branches(String),
    BrowserData,
    BrowserImport,
    BrowserClear,
    BotAccess,
    Plugins,
    GithubInstall,
    GithubCheck,
    GithubUpdate,
    GithubEnable,
    PluginBlocks,
    PluginStatusItems,
    PluginBlockOpened,
    Orchestrators,
    Memories,
    MemoryMutate,
    VaultStatus,
    VaultList,
    VaultAudit,
    VaultMutate,
    VaultPendingApprovals,
    Official,
    Other,
}

/// Uma aba: conversa com um agente ou um terminal.
pub struct Tab {
    pub id: String,
    pub title: String,
    pub state: AgentState,
    pub workspace_id: Option<String>,
    pub chat: bool,
    pub plugin: bool,
}

pub struct Store {
    link: Link,
    pending: HashMap<u64, Request>,
    next_id: u64,
    pub connected: bool,
    /// Mensagem a devolver ao campo depois de voltar a conversa: (conversa, texto).
    pub restore_prompt: Option<(String, String, Vec<ChatAttachment>)>,
    /// Conversas fora da lista (subagentes), para mostrá-las sem criar aba.
    pub side_threads: HashMap<String, Thread>,
    /// Verdadeiro somente quando conectado pelo canal privado herdado (`--ui-fd`).
    pub ui_privileged: bool,
    /// Modelo reserva aprovado, como o daemon informa.
    pub reserve: ReserveChoice,
    /// Pendências informadas pelo daemon (`attention.*`).
    pub attention: Vec<AttentionItem>,
    pub attention_loaded: bool,
    /// `(janela em foco, flutuante disponível, terminal focado)` já informado ao daemon.
    presence: (bool, bool, Option<String>),
    /// Mostrar notificação e tocar som; o daemon é quem avisa.
    notify: (bool, bool),
    pub error: Option<String>,
    pub projects: Vec<Project>,
    pub workspaces: Vec<Workspace>,
    pub terminals: Vec<TerminalInfo>,
    pub providers: Vec<Provider>,
    /// Skills descobertas pelo daemon para o autocomplete `@`.
    pub skills: Vec<ChatCommand>,
    /// Orquestradores customizados carregados de `<config_dir>/orchestrators/*.toml`.
    pub orchestrators: Vec<OrchestratorSpec>,
    /// Orquestrador selecionado em cada thread (`thread_id -> orchestrator_id`).
    pub thread_orchestrators: HashMap<String, String>,
    /// Orquestrador padrão salvo em `ui.json`, aplicado a novas conversas.
    pub preferred_orchestrator: Option<String>,
    /// Thread ACP reutilizada pelo assistente global Flux (opcional).
    pub assistant_thread_id: Option<String>,
    pub bot_threads: Vec<Thread>,
    /// `(conversa, bicho)` do bot recém-criado, esperando a tela adotar.
    pub created_bot: Option<(String, String)>,
    /// Se a visão do assistente global Flux está aberta no Shell.
    pub assistant_open: bool,
    /// Memórias persistentes carregadas do daemon (globais e por projeto).
    pub memories: Vec<MemoryEntry>,
    /// Último erro em operações de memória (ex.: segredo detectado ou canal sem privilégio).
    pub memory_error: Option<String>,
    /// Anexar memórias confirmadas como contexto opcional ao enviar prompts.
    pub memory_enabled: bool,
    /// Estado real do armazenamento seguro nativo do cofre.
    pub vault_status: VaultBackendStatus,
    /// Entradas (apenas metadados) cadastradas no cofre persistente.
    pub vault_entries: Vec<VaultEntry>,
    /// Eventos sanitizados de auditoria do cofre.
    pub vault_audit: Vec<VaultAuditEntry>,
    /// Último erro retornado pelo cofre.
    pub vault_error: Option<String>,
    /// Aprovações pendentes do cofre (`policy = ask`) por `thread_id`.
    pub pending_vault_approvals: HashMap<String, Vec<VaultApprovalRequest>>,
    /// Tokens efêmeros de aprovação do cofre (`request_id -> token`, zerados em desconexão).
    vault_tokens: HashMap<String, String>,
    pub plugins: Vec<PluginInfo>,
    pub github_busy: bool,
    pub github_page_open: bool,
    pub github_error: Option<String>,
    pub github_installed: Option<Value>,
    pub github_updates: Vec<Value>,
    pub official: Vec<OfficialPlugin>,
    pub browser: browser::BrowserView,
    /// Motor marcado no cartão antes de baixar.
    pub engine_choice: &'static str,
    pub plugin_blocks: Vec<PluginBlockInstance>,
    /// Pílulas de status enviadas por plugins (`status/set`).
    pub plugin_status_items: Vec<PluginStatusItem>,
    /// Toasts temporários exibidos no canto inferior direito (`notify/push`).
    pub plugin_toasts: Vec<(PluginNotification, Instant)>,
    pending_toast_timers: Vec<String>,
    last_focus_sent: Option<(Option<String>, Option<String>)>,
    /// Árvores `UiNode` renderizadas por plugins para slots ativos (`sidebar`, `tabbar`, `header`).
    pub slot_roots: HashMap<SlotKind, (String, Value)>,
    /// Ações nativas `app/action` enviadas por plugins de slot que precisam ser executadas no `Shell`/`Window`.
    pub pending_app_actions: Vec<(String, Value)>,
    last_slot_state_sent: Option<Value>,
    /// Posições escolhidas pelo usuário (vêm do `ui.json`).
    pub places: BTreeMap<String, String>,
    /// Blocos de plugin abertos (`"<plugin>/<bloco>"`, persiste em `ui.json`).
    pub open_blocks: Vec<String>,
    /// Aba salva em `ui.json`, restaurada assim que aparecer nas listas do daemon.
    pub preferred_active: Option<String>,
    /// Incrementado sempre que muda estado persistível em `ui.json`.
    pub prefs_rev: u64,
    /// Painel à frente em cada área.
    pub dock_active: HashMap<dock::Place, String>,
    blocks_loaded: bool,
    startup_done: HashSet<String>,
    pub usage: Vec<ProviderUsage>,
    pub usage_loading: bool,
    pub ws_status: Arc<WorkspaceStatus>,
    /// Por workspace: uma ação lenta não perde o resultado ao trocar de projeto.
    pub git: HashMap<String, git::GitPanel>,
    /// Branches locais por projeto, com a worktree que usa cada uma, para o card Ambiente.
    pub branches: HashMap<String, Vec<(String, Option<String>)>>,
    pub browser_import: browser_data::BrowserImportState,
    /// `None` enquanto o daemon não respondeu.
    pub bot_access: HashMap<String, Option<bool>>,
    pub ws_files: Arc<Vec<String>>,
    pub ws_diff_rows: Arc<Vec<DiffRow>>,
    pub ws_diff_path: Option<String>,
    diff_seq: u64,
    pub ws_file: Option<Arc<FileContent>>,
    /// Workspace ao qual `ws_file` pertence.
    pub ws_file_ws: Option<String>,
    /// Último erro ao carregar o arquivo selecionado.
    pub ws_file_error: Option<String>,
    /// Último arquivo aberto em cada workspace (`workspace_id -> rel_path`).
    pub selected_files: HashMap<String, String>,
    /// Rascunhos em memória preservados ao trocar arquivo, projeto ou fechar o painel.
    pub file_drafts: HashMap<(String, String), FileDraft>,
    /// Fluxo de fechamento aguardando salvamento dos rascunhos.
    pub close_pending: bool,
    pub close_ready: bool,
    pub close_focus_target: Option<(String, String)>,
    pub open_orphan_recovery: bool,
    closing_save_ids: HashSet<u64>,
    next_save_id: u64,
    next_file_seq: u64,
    last_read_seq: HashMap<(String, String), u64>,
    last_write_seq: HashMap<(String, String), u64>,
    /// Cache de modelos/effort por provedor para troca instantânea no seletor.
    pub model_cache: HashMap<String, Vec<ConfigOption>>,
    /// Trocas de provedor em voo (evita que o poll de 1s reverta a seleção otimista).
    switching_provider: HashMap<String, String>,
    pub threads: Vec<Thread>,
    /// Conversas já assinadas.
    pub chats: HashMap<String, Chat>,
    /// Perguntas interativas (`flux_ask_question`) pendentes por `thread_id`.
    pub pending_questions: HashMap<String, QuestionRequest>,
    /// Histórico compacto de perguntas respondidas/canceladas por `thread_id`.
    pub answered_questions: HashMap<String, Vec<QuestionResponse>>,
    /// Instante em que cada resposta foi exibida para contagem regressiva de 5s.
    pub answered_question_times: HashMap<String, Instant>,
    /// Pedidos privados de credenciais (`flux_request_credentials`) por `thread_id`.
    /// Suporta múltiplos pedidos concorrentes (ex.: subagentes delegados) sem sobrescrever.
    pub pending_credentials: HashMap<String, Vec<CredentialRequest>>,
    /// Tokens efêmeros de autorização emitidos pelo daemon exclusivamente para a UI (`request_id -> token`).
    credential_tokens: HashMap<String, String>,
    /// Histórico compacto de resultados de credenciais (sem valores nem saída).
    pub resolved_credentials: HashMap<String, Vec<(String, String, CredentialResponse)>>,
    /// Mensagens enfileiradas no daemon por `thread_id`.
    pub queued_prompts: HashMap<String, Vec<QueuedPrompt>>,
    /// Pedidos específicos de aprovação de worktree por `thread_id`.
    pub pending_worktrees: HashMap<String, Vec<WorktreeApprovalRequest>>,
    /// Tarefas temporárias de follow-up por `parent_thread_id`.
    pub followups: HashMap<String, Vec<FollowupTask>>,
    /// Subagentes delegados agrupados por `parent_thread_id`.
    pub subagents: HashMap<String, Vec<SubagentInfo>>,
    /// Tarefas já retiradas do card flutuante.
    pub screens: HashMap<String, Screen>,
    /// `None` mostra os terminais sem workspace.
    pub workspace: Option<String>,
    pub active: Option<String>,
    pub focused: Option<String>,
    /// Terminal embutido na página de Configurações para autenticar nova conta.
    pub login_terminal: Option<String>,
    selecting: Option<Selecting>,
    autoscroll: Option<Task<()>>,
    /// Lido e limpo por quem tem o `cx` para escrever na área de transferência.
    copied: Option<String>,
    /// Sessões PTY da sidebar direita por workspace (`workspace_id -> terminal_id`).
    pub sidebar_terminals: BTreeMap<String, String>,
    /// Terminal da sidebar atualmente anexado (`terminal.attach`).
    pub active_sidebar_terminal: Option<String>,
    sidebar_terminal_wanted: bool,
    pub sidebar_terminal_creating: HashMap<String, u64>,
    sidebar_terminal_gen: HashMap<String, u64>,
    pub sidebar_terminal_errors: HashMap<String, String>,
    sidebar_terminal_attach_backoff: HashMap<String, (Instant, u32)>,
    sidebar_terminal_born_seq: HashMap<String, u64>,
    terminal_list_seq: u64,
    pub terminals_loaded: bool,
    /// Quantidade de painéis simultâneos no palco (`1..=4`).
    pub pane_count: u8,
    /// IDs das abas fixadas em cada painel visível (até 4).
    pub pane_slots: Vec<String>,
    sizes: HashMap<String, (u16, u16)>,
    _tasks: [Task<()>; 3],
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
                cx.background_executor().timer(Duration::from_secs(5)).await;
                if this.update(cx, |store, _| store.refresh()).is_err() {
                    break;
                }
            }
        });
        let changes = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                if this.update(cx, |store, _| store.poll_changes()).is_err() {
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
            restore_prompt: None,
            side_threads: HashMap::new(),
            ui_privileged: false,
            reserve: ReserveChoice::default(),
            error: None,
            projects: Vec::new(),
            workspaces: Vec::new(),
            terminals: Vec::new(),
            providers: Vec::new(),
            skills: Vec::new(),
            orchestrators: Vec::new(),
            thread_orchestrators: HashMap::new(),
            preferred_orchestrator: None,
            assistant_thread_id: None,
            bot_threads: Vec::new(),
            created_bot: None,
            assistant_open: false,
            memories: Vec::new(),
            memory_error: None,
            memory_enabled: false,
            vault_status: VaultBackendStatus {
                state: VaultBackendState::Unavailable,
                backend: tr!("desconhecido", "unknown").into(),
                reason: None,
            },
            vault_entries: Vec::new(),
            vault_audit: Vec::new(),
            vault_error: None,
            pending_vault_approvals: HashMap::new(),
            vault_tokens: HashMap::new(),
            plugins: Vec::new(),
            github_busy: false,
            github_page_open: false,
            github_error: None,
            github_installed: None,
            github_updates: Vec::new(),
            official: Vec::new(),
            browser: Default::default(),
            engine_choice: "chrome",
            plugin_blocks: Vec::new(),
            plugin_status_items: Vec::new(),
            plugin_toasts: Vec::new(),
            pending_toast_timers: Vec::new(),
            last_focus_sent: None,
            slot_roots: HashMap::new(),
            pending_app_actions: Vec::new(),
            last_slot_state_sent: None,
            places: BTreeMap::new(),
            open_blocks: Vec::new(),
            preferred_active: None,
            prefs_rev: 0,
            dock_active: HashMap::new(),
            blocks_loaded: false,
            startup_done: HashSet::new(),
            usage: Vec::new(),
            usage_loading: false,
            ws_status: Arc::new(WorkspaceStatus::default()),
            git: HashMap::new(),
            branches: HashMap::new(),
            browser_import: Default::default(),
            bot_access: HashMap::new(),
            ws_files: Arc::new(Vec::new()),
            ws_diff_rows: Arc::new(Vec::new()),
            ws_diff_path: None,
            diff_seq: 0,
            ws_file: None,
            ws_file_ws: None,
            ws_file_error: None,
            selected_files: HashMap::new(),
            file_drafts: HashMap::new(),
            close_pending: false,
            close_ready: false,
            close_focus_target: None,
            open_orphan_recovery: false,
            closing_save_ids: HashSet::new(),
            next_save_id: 0,
            next_file_seq: 0,
            last_read_seq: HashMap::new(),
            last_write_seq: HashMap::new(),
            model_cache: HashMap::new(),
            switching_provider: HashMap::new(),
            threads: Vec::new(),
            chats: HashMap::new(),
            pending_questions: HashMap::new(),
            attention: Vec::new(),
            attention_loaded: false,
            presence: (false, false, None),
            notify: (true, true),
            answered_questions: HashMap::new(),
            answered_question_times: HashMap::new(),
            pending_credentials: HashMap::new(),
            credential_tokens: HashMap::new(),
            resolved_credentials: HashMap::new(),
            queued_prompts: HashMap::new(),
            pending_worktrees: HashMap::new(),
            followups: HashMap::new(),
            subagents: HashMap::new(),
            screens: HashMap::new(),
            workspace: None,
            active: None,
            focused: None,
            login_terminal: None,
            selecting: None,
            autoscroll: None,
            copied: None,
            sidebar_terminals: BTreeMap::new(),
            active_sidebar_terminal: None,
            sidebar_terminal_wanted: false,
            sidebar_terminal_creating: HashMap::new(),
            sidebar_terminal_gen: HashMap::new(),
            sidebar_terminal_errors: HashMap::new(),
            sidebar_terminal_attach_backoff: HashMap::new(),
            sidebar_terminal_born_seq: HashMap::new(),
            terminal_list_seq: 0,
            terminals_loaded: false,
            pane_count: 1,
            pane_slots: Vec::new(),
            sizes: HashMap::new(),
            _tasks: [receive, poll, changes],
        }
    }

    fn call(&mut self, request: Request, method: &str, params: Value) {
        self.next_id += 1;
        self.pending.insert(self.next_id, request);
        let mut envelope = serde_json::Map::with_capacity(4);
        envelope.insert("jsonrpc".into(), Value::String("2.0".into()));
        envelope.insert("id".into(), Value::Number(self.next_id.into()));
        envelope.insert("method".into(), Value::String(method.to_owned()));
        envelope.insert("params".into(), params);
        self.link.send(Value::Object(envelope));
    }

    fn refresh(&mut self) {
        if self.connected {
            self.call(Request::Projects, "project.list", json!({}));
            self.call(Request::Workspaces, "workspace.list", json!({}));
            self.terminal_list_seq = self.terminal_list_seq.wrapping_add(1);
            let seq = self.terminal_list_seq;
            self.call(Request::Terminals(seq), "terminal.list", json!({}));
            self.call(Request::Threads, "acp.thread_list", json!({}));
            if self
                .providers
                .iter()
                .any(|p| p.available && !self.model_cache.contains_key(&p.id))
            {
                self.call(Request::Providers, "acp.providers", json!({}));
            }
        }
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        let changed = match event {
            Event::Connected { privileged } => {
                self.connected = true;
                self.ui_privileged = privileged;
                self.error = None;
                self.load_reserve();
                self.call(Request::Attention, "attention.list", json!({}));
                self.send_presence();
                self.call(Request::Providers, "acp.providers", json!({}));
                self.call(
                    Request::Skills,
                    "acp.skills",
                    json!({"workspace_id": self.workspace}),
                );
                self.call(Request::Plugins, "plugin.list", json!({}));
                if self.github_page_open {
                    self.github_check();
                }
                self.call(Request::Official, "official.list", json!({}));
                self.call(Request::Orchestrators, "orchestrator.list", json!({}));
                if self.ui_privileged {
                    self.call(Request::Memories, "memory.list", json!({}));
                    self.call(Request::VaultStatus, "vault.status", json!({}));
                    self.call(Request::VaultList, "vault.list", json!({}));
                    self.call(
                        Request::VaultPendingApprovals,
                        "vault.pending_approvals",
                        json!({}),
                    );
                }
                self.call(Request::PluginBlocks, "plugin.blocks", json!({}));
                self.call(Request::PluginStatusItems, "plugin.status_items", json!({}));
                self.call(Request::Usage, "acp.usage", json!({}));
                self.call(Request::BotThreads, "acp.bot_list", json!({}));
                self.call(
                    Request::PendingQuestions,
                    "acp.pending_questions",
                    json!({}),
                );
                if self.ui_privileged {
                    self.call(
                        Request::PendingCredentials,
                        "acp.pending_credentials",
                        json!({}),
                    );
                    self.call(
                        Request::PendingWorktrees,
                        "acp.pending_worktree_approvals",
                        json!({}),
                    );
                }
                self.call(Request::Followups, "acp.followup_tasks", json!({}));
                self.call(Request::Subagents, "acp.subagents", json!({}));
                self.refresh();
                true
            }
            Event::Disconnected(error) => {
                self.connected = false;
                self.github_busy = false;
                self.ui_privileged = false;
                self.error = error;
                self.pending.clear();
                self.screens.clear();
                self.sizes.clear();
                self.chats.clear();
                self.attention.clear();
                self.attention_loaded = false;
                self.pending_questions.clear();
                self.bot_threads.clear();
                self.pending_credentials.clear();
                crate::blocks::credentials::zeroize_map(&mut self.credential_tokens);
                self.pending_worktrees.clear();
                self.queued_prompts.clear();
                self.followups.clear();
                self.subagents.clear();
                self.memories.clear();
                self.memory_error = None;
                self.vault_entries.clear();
                self.vault_audit.clear();
                self.vault_error = None;
                self.pending_vault_approvals.clear();
                crate::blocks::credentials::zeroize_map(&mut self.vault_tokens);
                self.browser.watching = false;
                self.link.set_browser_watching(false);
                self.login_terminal = None;
                self.active_sidebar_terminal = None;
                self.sidebar_terminal_creating.clear();
                self.sidebar_terminal_errors.clear();
                self.sidebar_terminal_attach_backoff.clear();
                self.sidebar_terminal_born_seq.clear();
                self.terminals_loaded = false;
                self.close_pending = false;
                self.closing_save_ids.clear();
                for draft in self.file_drafts.values_mut() {
                    if draft.saving {
                        draft.saving = false;
                        draft.save_id = None;
                        draft.save_content = None;
                        let msg = tr!(
                            "Desconectado do daemon; rascunho preservado em memória.",
                            "Disconnected from daemon; draft preserved in memory."
                        );
                        if draft.save_as_open {
                            draft.save_as_error = Some(msg.into());
                        } else {
                            draft.error = Some(msg.into());
                        }
                    }
                }
                true
            }
            Event::Message(message) => self.on_message(message),
            Event::Frame(latest) => {
                let shot = latest.lock().unwrap_or_else(|e| e.into_inner()).take();
                shot.is_some_and(|shot| self.on_browser_frame(shot))
            }
        };
        if let Some(text) = self.copied.take() {
            #[cfg(target_os = "linux")]
            cx.write_to_primary(ClipboardItem::new_string(text.clone()));
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        if changed {
            self.notify_focus_changed();
            let toast_ids = std::mem::take(&mut self.pending_toast_timers);
            for toast_id in toast_ids {
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_secs(4)).await;
                    let _ = this.update(cx, |store, cx| {
                        store.dismiss_toast(&toast_id, cx);
                    });
                })
                .detach();
            }
            cx.notify();
        }
    }

    pub(crate) fn on_message(&mut self, mut message: Value) -> bool {
        if message["method"] == "terminal.grid" {
            if let Ok(frame) = serde_json::from_value::<Frame>(message["params"].take())
                && let Some(screen) = self.screens.get_mut(&frame.id)
            {
                screen.apply(frame);
                return true;
            }
            return false;
        }
        if message["method"] == "browser.url" && (self.browser.open || self.browser.watching) {
            if let Some(url) = message["params"]["url"].as_str() {
                self.browser.url = url.to_owned();
                return true;
            }
            return false;
        }
        if message["method"] == "browser.closed" {
            self.browser.show(None);
            self.browser.loading = false;
            self.browser.action = None;
            return self.browser.open;
        }
        if message["method"] == "browser.navigated" {
            let failed = !message["params"]["error"].is_null();
            self.browser.failed = failed;
            if failed {
                self.browser.loading = false;
                self.browser.show(None);
            }
            return self.browser.open;
        }
        if message["method"] == "acp.event" {
            self.on_agent_event(message["params"].take());
            return true;
        }
        if message["method"] == "orchestrator.event" {
            let params = message["params"].take();
            if params["kind"] == "reloaded"
                && let Ok(list) =
                    serde_json::from_value::<Vec<OrchestratorSpec>>(params["orchestrators"].clone())
            {
                self.apply_orchestrators(list);
                return true;
            }
            self.call(Request::Orchestrators, "orchestrator.list", json!({}));
            return true;
        }
        if message["method"] == "memory.event" {
            self.call(Request::Memories, "memory.list", json!({}));
            return true;
        }
        if message["method"] == "vault.event" {
            if self.ui_privileged {
                let kind = message["params"]["kind"].as_str().unwrap_or_default();
                if matches!(kind, "approval_opened" | "approval_resolved") {
                    self.call(
                        Request::VaultPendingApprovals,
                        "vault.pending_approvals",
                        json!({}),
                    );
                }
                self.call(Request::VaultList, "vault.list", json!({}));
            }
            return true;
        }
        if message["method"] == "attention.changed" {
            return self.set_attention(message["params"].take());
        }
        if message["method"] == "plugin.event" {
            let params = message["params"].take();
            let kind = params["kind"].as_str().unwrap_or_default();
            if kind == "official" {
                self.call(Request::Official, "official.list", json!({}));
                return false;
            }
            if kind == "browser" {
                let action = params["data"]["action"].as_str().unwrap_or_default();
                self.on_browser_action(action);
                return true;
            }
            if kind == "block_updated"
                && let Ok(updated) =
                    serde_json::from_value::<PluginBlockInstance>(params["data"].clone())
            {
                if let Some(slot) = self.plugin_blocks.iter_mut().find(|b| b.id == updated.id) {
                    if *slot == updated {
                        return false;
                    }
                    *slot = updated;
                } else {
                    self.plugin_blocks.push(updated);
                }
                return true;
            }
            if kind == "slot_updated"
                && let Some(plugin_id) = params["data"]["plugin_id"].as_str()
                && let Ok(slot) = serde_json::from_value::<SlotKind>(params["data"]["slot"].clone())
            {
                let root = params["data"]["root"].clone();
                let entry = (plugin_id.to_owned(), root);
                if self.slot_roots.get(&slot) == Some(&entry) {
                    return false;
                }
                self.slot_roots.insert(slot, entry);
                return true;
            }
            if kind == "app_action"
                && let Some(action) = params["data"]["action"].as_str()
            {
                let payload = params["data"]["payload"].clone();
                self.pending_app_actions.push((action.to_owned(), payload));
                return true;
            }
            if kind == "status_updated"
                && let Ok(items) =
                    serde_json::from_value::<Vec<PluginStatusItem>>(params["data"]["items"].clone())
            {
                if self.plugin_status_items == items {
                    return false;
                }
                self.plugin_status_items = items;
                return true;
            }
            if kind == "notification"
                && let Ok(notif) = serde_json::from_value::<PluginNotification>(
                    params["data"]["notification"].clone(),
                )
            {
                self.push_plugin_notification(notif);
                return true;
            }
            if kind == "state"
                && let Some(pid) = params["data"]["plugin_id"].as_str()
                && let Ok(st) =
                    serde_json::from_value::<PluginState>(params["data"]["state"].clone())
                && matches!(st, PluginState::Disabled | PluginState::Crashed)
            {
                self.slot_roots.retain(|_, (owner, _)| owner != pid);
                self.last_slot_state_sent = None;
            }
            self.call(Request::Plugins, "plugin.list", json!({}));
            return true;
        }
        let Some(request) = message["id"]
            .as_u64()
            .and_then(|id| self.pending.remove(&id))
        else {
            return false;
        };
        if let Some(error) = message["error"]["message"].as_str() {
            match request {
                // Daemon anterior a esta versão: sem avisos, sem erro na tela.
                Request::Attention => {}
                Request::GithubInstall
                | Request::GithubCheck
                | Request::GithubUpdate
                | Request::GithubEnable => {
                    self.github_busy = false;
                    self.github_error = Some(error.to_owned());
                }
                Request::Memories | Request::MemoryMutate => {
                    self.memory_error = Some(error.to_owned());
                }
                Request::VaultStatus
                | Request::VaultList
                | Request::VaultAudit
                | Request::VaultMutate
                | Request::VaultPendingApprovals => {
                    self.vault_error = Some(error.to_owned());
                }
                Request::NewSession(_) | Request::BotCreated(_) => {
                    self.error = Some(error.to_owned());
                }
                Request::AssistantThreadCreated => {
                    self.error = Some(error.to_owned());
                }
                Request::ThreadCreated => {
                    self.error = Some(error.to_owned());
                }
                Request::WsStatus(_) => {
                    self.ws_status = Arc::new(WorkspaceStatus::default());
                }
                Request::GitFlow(_) => {}
                Request::BrowserImport => self.finish_browser_import(Err(error)),
                Request::BrowserClear => self.finish_browser_clear(Some(error)),
                Request::GitCiPrompt { ws, .. } => {
                    self.finish_git_action(&ws, false, Some(error));
                }
                Request::CommitMessage { ws, seq } => {
                    self.finish_commit_message(&ws, seq, Err(error));
                }
                Request::GitAction { ws, commit } => {
                    self.finish_git_action(&ws, commit, Some(error));
                }
                Request::WsDiff(..) => {
                    self.ws_diff_rows = Arc::new(Vec::new());
                }
                Request::WsFiles => {
                    self.ws_files = Arc::new(Vec::new());
                }
                Request::WsFile(ws, path, req_seq) => {
                    let key = (ws.clone(), path.clone());
                    let min_seq = self
                        .last_write_seq
                        .get(&key)
                        .copied()
                        .unwrap_or(0)
                        .max(self.last_read_seq.get(&key).copied().unwrap_or(0));
                    if req_seq < min_seq {
                        return false;
                    }
                    self.last_read_seq.insert(key.clone(), req_seq);
                    if let Some(draft) = self.file_drafts.get_mut(&key) {
                        let lower = error.to_lowercase();
                        if lower.contains("não encontrado") || lower.contains("not found") {
                            draft.status = DraftStatus::Conflict;
                            draft.conflict = Some(FileConflict {
                                reason: tr!(
                                    "O arquivo foi removido no disco.",
                                    "The file was removed from disk."
                                )
                                .into(),
                                actual_version: None,
                                disk_content: None,
                                disk_truncated: false,
                                disk_binary: false,
                                disk_utf8_valid: true,
                            });
                            draft.show_diff = true;
                        } else {
                            draft.error = Some(error.to_owned());
                        }
                    } else if self.selected_files.get(&ws).map(String::as_str)
                        == Some(path.as_str())
                        && self.focused_workspace().as_deref() == Some(ws.as_str())
                    {
                        self.ws_file = None;
                        self.ws_file_ws = Some(ws);
                        self.ws_file_error = Some(error.to_owned());
                    }
                }
                Request::WsFileWrite {
                    ws,
                    orig_path,
                    save_id,
                    create_new,
                    ..
                } => {
                    let key = (ws.clone(), orig_path.clone());
                    if let Some(draft) = self.file_drafts.get_mut(&key)
                        && draft.save_id == Some(save_id)
                    {
                        draft.saving = false;
                        draft.save_id = None;
                        draft.save_content = None;
                        if create_new {
                            draft.save_as_error = Some(error.to_owned());
                        } else {
                            draft.error = Some(error.to_owned());
                        }
                    }
                    if self.closing_save_ids.remove(&save_id) && self.close_pending {
                        self.close_pending = false;
                        self.closing_save_ids.clear();
                        self.close_focus_target = Some(key);
                    }
                }
                Request::SidebarTerminal(ws, req_gen) => {
                    if self.sidebar_terminal_creating.get(&ws) == Some(&req_gen) {
                        self.sidebar_terminal_creating.remove(&ws);
                    }
                    if self.sidebar_terminal_gen.get(&ws).copied().unwrap_or(0) == req_gen {
                        self.sidebar_terminal_errors.insert(ws, error.to_owned());
                    }
                }
                other => {
                    let mut recover_missing_sidebar = false;
                    if let Request::Attach(id) = &other {
                        let id = id.clone();
                        self.screens.remove(&id);
                        self.sizes.remove(&id);
                        if self.active_sidebar_terminal.as_deref() == Some(&id) {
                            self.active_sidebar_terminal = None;
                        }
                        if let Some(ws) = self
                            .sidebar_terminals
                            .iter()
                            .find(|(_, tid)| **tid == id)
                            .map(|(ws, _)| ws.clone())
                        {
                            let lower = error.to_lowercase();
                            if lower.contains("não encontrado") || lower.contains("not found") {
                                recover_missing_sidebar = true;
                                self.sidebar_terminals.remove(&ws);
                                self.terminals.retain(|t| t.id != id);
                                self.sidebar_terminal_attach_backoff.remove(&id);
                                self.sidebar_terminal_errors.remove(&ws);
                                self.mark_prefs_dirty();
                                if self.connected {
                                    self.terminal_list_seq = self.terminal_list_seq.wrapping_add(1);
                                    let seq = self.terminal_list_seq;
                                    self.call(Request::Terminals(seq), "terminal.list", json!({}));
                                }
                            } else {
                                let prev = self
                                    .sidebar_terminal_attach_backoff
                                    .get(&id)
                                    .map(|(_, attempts)| *attempts)
                                    .unwrap_or(0);
                                let next_attempt = prev.saturating_add(1);
                                let wait_ms = (250u64 << prev.min(5)).min(5_000);
                                self.sidebar_terminal_attach_backoff.insert(
                                    id,
                                    (
                                        Instant::now() + Duration::from_millis(wait_ms),
                                        next_attempt,
                                    ),
                                );
                                self.sidebar_terminal_errors.insert(ws, error.to_owned());
                            }
                        }
                    }
                    if !recover_missing_sidebar {
                        self.error = Some(error.to_owned());
                    }
                }
            }
            return true;
        }
        let result = message["result"].take();
        match request {
            Request::Selection => {
                self.copied = result["text"].as_str().map(str::to_owned);
            }
            Request::Projects => {
                let next: Vec<Project> = serde_json::from_value(result).unwrap_or_default();
                if next == self.projects {
                    return false;
                }
                self.projects = next;
            }
            Request::Workspaces => {
                let next: Vec<Workspace> = serde_json::from_value(result).unwrap_or_default();
                if next == self.workspaces {
                    return false;
                }
                self.workspaces = next;
                let known = |id: &String| self.workspaces.iter().any(|w| &w.id == id);
                if !self.workspace.as_ref().is_some_and(known) {
                    self.workspace = self.workspaces.first().map(|w| w.id.clone());
                }
                self.sync_visible();
                self.open_startup_blocks();
                self.call(
                    Request::Skills,
                    "acp.skills",
                    json!({"workspace_id": self.workspace}),
                );
                self.refresh_review();
            }
            Request::Terminals(list_seq) => {
                let first_load = !self.terminals_loaded;
                self.terminals_loaded = true;
                let mut next: Vec<TerminalInfo> =
                    serde_json::from_value(result).unwrap_or_default();
                let mut changed = first_load || next != self.terminals;
                // Preserva terminais da sidebar recém-criados após o envio deste `terminal.list`.
                for (tid, born) in &self.sidebar_terminal_born_seq {
                    if *born >= list_seq
                        && !next.iter().any(|t| t.id == *tid)
                        && let Some(existing) = self.terminals.iter().find(|t| t.id == *tid)
                    {
                        next.push(existing.clone());
                        changed = true;
                    }
                }
                if !changed {
                    return false;
                }
                self.terminals = next;
                self.reconcile_sidebar_terminals(list_seq);
                self.sync_visible();
                if self.sidebar_terminal_wanted {
                    self.sync_sidebar_terminal(true);
                }
            }
            Request::Attach(id) => {
                self.sidebar_terminal_attach_backoff.remove(&id);
                if let Some(ws) = self
                    .sidebar_terminals
                    .iter()
                    .find(|(_, tid)| **tid == id)
                    .map(|(ws, _)| ws.clone())
                {
                    self.sidebar_terminal_errors.remove(&ws);
                }
                if let Some(screen) = self.screens.get_mut(&id)
                    && let Ok(frame) = serde_json::from_value(result["frame"].clone())
                {
                    screen.apply(frame);
                }
            }
            Request::Created => {
                if let Ok(info) = serde_json::from_value::<TerminalInfo>(result) {
                    let id = info.id.clone();
                    let ws = info.workspace_id.clone();
                    self.terminals.push(info);
                    self.focus_new_tab(&id, ws);
                }
            }
            Request::LoginTerminal => {
                if let Ok(info) = serde_json::from_value::<TerminalInfo>(result) {
                    let id = info.id.clone();
                    self.login_terminal = Some(id.clone());
                    self.screens.insert(id.clone(), Screen::default());
                    self.call(
                        Request::Attach(id.clone()),
                        "terminal.attach",
                        json!({"id": id, "grid": true}),
                    );
                }
            }
            Request::SidebarTerminal(ws, req_gen) => {
                if self.sidebar_terminal_creating.get(&ws) == Some(&req_gen) {
                    self.sidebar_terminal_creating.remove(&ws);
                }
                let current_gen = self.sidebar_terminal_gen.get(&ws).copied().unwrap_or(0);
                if let Ok(info) = serde_json::from_value::<TerminalInfo>(result) {
                    let id = info.id.clone();
                    // Resultado obsoleto (ex.: restart disparado enquanto o create anterior estava em voo)
                    // ou duplicado: encerra o PTY órfão imediatamente para não vazar sessão.
                    if req_gen != current_gen
                        || self
                            .sidebar_terminals
                            .get(&ws)
                            .is_some_and(|existing| existing != &id)
                    {
                        if self.connected {
                            self.call(Request::Other, "terminal.kill", json!({"id": id}));
                        }
                        return false;
                    }
                    self.sidebar_terminal_errors.remove(&ws);
                    self.sidebar_terminal_attach_backoff.remove(&id);
                    if !self.terminals.iter().any(|t| t.id == id) {
                        self.terminals.push(info);
                    }
                    self.sidebar_terminals.insert(ws.clone(), id.clone());
                    self.sidebar_terminal_born_seq
                        .insert(id.clone(), self.terminal_list_seq);
                    self.mark_prefs_dirty();
                    if self.sidebar_terminal_wanted
                        && self.focused_workspace().as_deref() == Some(ws.as_str())
                    {
                        self.sync_sidebar_terminal(true);
                    }
                } else if req_gen == current_gen {
                    self.sidebar_terminal_errors.insert(
                        ws,
                        tr!(
                            "Resposta inválida ao criar terminal.",
                            "Invalid response creating terminal."
                        )
                        .into(),
                    );
                }
            }
            Request::Providers => {
                let next: Vec<Provider> = serde_json::from_value(result).unwrap_or_default();
                let mut cache_changed = false;
                for p in &next {
                    if !p.config_options.is_empty()
                        && self.model_cache.get(&p.id) != Some(&p.config_options)
                    {
                        self.model_cache
                            .insert(p.id.clone(), p.config_options.clone());
                        cache_changed = true;
                    }
                }
                if next == self.providers && !cache_changed {
                    return false;
                }
                self.providers = next;
            }
            Request::Reserve => {
                self.reserve = serde_json::from_value(result).unwrap_or_default();
            }
            Request::Usage => {
                self.usage_loading = false;
                self.usage = serde_json::from_value(result).unwrap_or_default();
            }
            Request::AccountAdded => {
                self.error = None;
                if let Ok(cmd) =
                    serde_json::from_value::<Vec<String>>(result["login_command"].clone())
                    && !cmd.is_empty()
                {
                    if let Some(old) = self.login_terminal.take() {
                        self.screens.remove(&old);
                        self.call(Request::Other, "terminal.kill", json!({"id": old}));
                    }
                    let params = json!({"workspace_id": self.workspace, "command": cmd});
                    self.call(Request::LoginTerminal, "terminal.create", params);
                }
                self.call(Request::Providers, "acp.providers", json!({}));
            }
            Request::Threads => {
                let mut threads: Vec<Thread> = serde_json::from_value(result).unwrap_or_default();
                for t in &mut threads {
                    if let Some(target) = self.switching_provider.get(&t.id) {
                        t.provider_id = target.clone();
                    }
                }
                if threads == self.threads {
                    if self.assistant_open && self.ensure_assistant_loaded() {
                        return true;
                    }
                    return false;
                }
                self.threads = threads;
                self.sync_visible();
                if self.assistant_open {
                    self.ensure_assistant_loaded();
                }
            }
            Request::SubagentOpened => {
                if let Ok(thread) = serde_json::from_value::<Thread>(result) {
                    let id = thread.id.clone();
                    let ws = Some(thread.workspace_id.clone());
                    if !self.threads.iter().any(|t| t.id == id) {
                        self.threads.push(thread);
                    }
                    self.ensure_chat_loaded(&id);
                    self.focus_new_tab(&id, ws);
                }
            }
            Request::SetProvider(id) => {
                self.switching_provider.remove(&id);
            }
            Request::ThreadCreated => {
                if let Ok(thread) = serde_json::from_value::<Thread>(result) {
                    let id = thread.id.clone();
                    let ws = Some(thread.workspace_id.clone());
                    self.threads.push(thread);
                    if let Some(oid) = self.preferred_orchestrator.clone()
                        && self
                            .orchestrators
                            .iter()
                            .any(|o| o.id == oid && o.error.is_none())
                    {
                        self.select_orchestrator_no_cx(&id, &oid);
                    }
                    self.focus_new_tab(&id, ws);
                }
            }
            Request::BotCreated(animal) => {
                if let Ok(thread) = serde_json::from_value::<Thread>(result) {
                    // O evento `bot_created` pode ter chegado antes da resposta.
                    if !self.bot_threads.iter().any(|bot| bot.id == thread.id) {
                        self.bot_threads.push(thread.clone());
                    }
                    if !self.threads.iter().any(|t| t.id == thread.id) {
                        self.threads.push(thread.clone());
                    }
                    self.created_bot = Some((thread.id, animal));
                }
            }
            Request::NewSession(id) => {
                if let Some(chat) = self.chats.get_mut(&id) {
                    chat.context_from = result["context_from"].as_u64().unwrap_or(0) as u32;
                    chat.context_used = 0;
                    chat.context_cost_usd = None;
                    chat.version += 1;
                }
            }
            Request::AssistantThreadCreated => {
                if let Ok(thread) = serde_json::from_value::<Thread>(result) {
                    let id = thread.id.clone();
                    self.threads.push(thread);
                    self.assistant_thread_id = Some(id.clone());
                    self.mark_prefs_dirty();
                    if let Some(oid) = self.preferred_orchestrator.clone()
                        && self
                            .orchestrators
                            .iter()
                            .any(|o| o.id == oid && o.error.is_none())
                    {
                        self.select_orchestrator_no_cx(&id, &oid);
                    }
                    self.ensure_chat_loaded(&id);
                }
            }
            Request::BotThreads => {
                if let Ok(list) = serde_json::from_value(result) {
                    self.bot_threads = list;
                }
            }
            Request::PendingQuestions => {
                if let Ok(list) = serde_json::from_value::<Vec<QuestionRequest>>(result) {
                    self.pending_questions.clear();
                    for req in list {
                        self.pending_questions.insert(req.thread_id.clone(), req);
                    }
                }
            }
            Request::PendingCredentials => {
                self.pending_credentials.clear();
                crate::blocks::credentials::zeroize_map(&mut self.credential_tokens);
                let mut result = result;
                if let Some(list) = result.as_array_mut() {
                    for item in list {
                        if let Ok(req) =
                            serde_json::from_value::<CredentialRequest>(item["request"].take())
                        {
                            if let Value::String(tok) = item["auth_token"].take() {
                                self.credential_tokens.insert(req.request_id.clone(), tok);
                            }
                            self.pending_credentials
                                .entry(req.thread_id.clone())
                                .or_default()
                                .push(req);
                        }
                    }
                }
                link::zeroize_json(&mut result);
            }
            Request::PendingWorktrees => {
                self.pending_worktrees.clear();
                if let Ok(list) = serde_json::from_value::<Vec<WorktreeApprovalRequest>>(result) {
                    for req in list {
                        self.pending_worktrees
                            .entry(req.thread_id.clone())
                            .or_default()
                            .push(req);
                    }
                }
            }
            Request::Followups => {
                if let Ok(list) = serde_json::from_value::<Vec<FollowupTask>>(result) {
                    self.followups.clear();
                    for task in list {
                        self.upsert_followup(task);
                    }
                }
            }
            Request::Subagents => {
                if let Ok(list) = serde_json::from_value::<Vec<SubagentInfo>>(result) {
                    self.subagents.clear();
                    for info in list {
                        self.upsert_subagent(info);
                    }
                }
            }
            Request::History(id) => {
                if self.assistant_thread_id.as_deref() == Some(id.as_str()) {
                    self.call(Request::BotThreads, "acp.bot_list", json!({}));
                }
                if let Ok(tasks) =
                    serde_json::from_value::<Vec<SubagentInfo>>(result["subagents"].clone())
                {
                    self.subagents.insert(id.clone(), tasks);
                }
                if let Ok(items) =
                    serde_json::from_value::<Vec<QueuedPrompt>>(result["queued_prompts"].clone())
                {
                    if items.is_empty() {
                        self.queued_prompts.remove(&id);
                    } else {
                        self.queued_prompts.insert(id.clone(), items);
                    }
                }
                if !self.threads.iter().any(|t| t.id == id)
                    && let Ok(thread) = serde_json::from_value::<Thread>(result["thread"].clone())
                {
                    self.side_threads.insert(id.clone(), thread);
                }
                let provider_id = self.thread_of(&id).map(|t| t.provider_id);
                if let Some(chat) = self.chats.get_mut(&id) {
                    chat.load(&result);
                    if let Some(pid) = provider_id {
                        if !chat.config_options.is_empty() {
                            self.model_cache.insert(pid, chat.config_options.clone());
                        } else if let Some(cached) = self.model_cache.get(&pid) {
                            chat.config_options = cached.clone();
                        }
                    }
                }
            }
            Request::Diff(id, turn) => {
                if let Some(chat) = self.chats.get_mut(&id) {
                    let patch = result["patch"].as_str().unwrap_or_default();
                    chat.set_diff(turn, Some(patch.to_owned()));
                }
            }
            Request::Rewound(id) => {
                self.error = None;
                self.refresh_review();
                self.restore_prompt = result["prompt"].as_str().map(|prompt| {
                    let attachments =
                        serde_json::from_value(result["attachments"].clone()).unwrap_or_default();
                    (id.clone(), prompt.to_owned(), attachments)
                });
                self.chats.insert(id.clone(), Chat::default());
                let params = json!({"thread_id": id});
                self.call(Request::History(id), "acp.thread_history", params);
            }
            Request::Reverted => {
                self.error = None;
                self.refresh_review();
            }
            Request::AddProject => {
                self.error = None;
                self.refresh();
            }
            Request::WsStatus(ws) => {
                if self.focused_workspace().as_deref() != Some(ws.as_str()) {
                    return false;
                }
                if let Ok(status) = serde_json::from_value::<WorkspaceStatus>(result) {
                    // A branch gravada envelhece quando se troca de branch fora do Flux.
                    let renamed = self
                        .workspaces
                        .iter_mut()
                        .find(|w| w.id == ws && w.branch != status.branch)
                        .map(|w| w.branch = status.branch.clone())
                        .is_some();
                    if *self.ws_status == status && !renamed {
                        return false;
                    }
                    self.ws_status = Arc::new(status);
                }
            }
            Request::GitFlow(ws) => self.apply_git_flow(&ws, result),
            Request::GitCiPrompt { ws, thread } => {
                self.finish_git_action(&ws, false, None);
                if self
                    .threads
                    .iter()
                    .any(|t| t.id == thread && t.workspace_id == ws)
                    && let Some(prompt) = result["prompt"].as_str().filter(|text| !text.is_empty())
                {
                    self.prompt(&thread, prompt, &[]);
                }
            }
            Request::CommitMessage { ws, seq } => {
                let message = result["message"].as_str().unwrap_or_default();
                self.finish_commit_message(&ws, seq, Ok(message));
            }
            Request::GitAction { ws, commit } => self.finish_git_action(&ws, commit, None),
            Request::WsFiles => {
                if let Ok(files) = serde_json::from_value::<Vec<String>>(result) {
                    self.ws_files = Arc::new(files);
                }
            }
            Request::WsDiff(path, seq) => {
                if seq != self.diff_seq {
                    return false;
                }
                let patch = result["patch"].as_str().unwrap_or_default();
                let rows = parse_unified_diff(patch);
                if self.ws_diff_path == path && *self.ws_diff_rows == rows {
                    return false;
                }
                self.ws_diff_path = path;
                self.ws_diff_rows = Arc::new(rows);
            }
            Request::WsFile(ws, path, req_seq) => {
                let key = (ws.clone(), path.clone());
                let min_seq = self
                    .last_write_seq
                    .get(&key)
                    .copied()
                    .unwrap_or(0)
                    .max(self.last_read_seq.get(&key).copied().unwrap_or(0));
                if req_seq < min_seq {
                    return false;
                }
                self.last_read_seq.insert(key.clone(), req_seq);
                match serde_json::from_value::<FileContent>(result) {
                    Ok(file) => {
                        if let Some(draft) = self.file_drafts.get_mut(&key) {
                            if file.version.as_deref() != Some(draft.base_version.as_str()) {
                                let reason = if file.truncated {
                                    tr!(
                                        "O arquivo no disco passou de 512 KiB.",
                                        "The file on disk now exceeds 512 KiB."
                                    )
                                    .to_owned()
                                } else if file.binary {
                                    tr!(
                                        "O arquivo no disco agora é binário.",
                                        "The file on disk is now binary."
                                    )
                                    .to_owned()
                                } else if !file.utf8_valid {
                                    tr!(
                                        "O arquivo no disco não é UTF-8 válido.",
                                        "The file on disk is not valid UTF-8."
                                    )
                                    .to_owned()
                                } else if let Some(ro) = &file.readonly_reason {
                                    ro.clone()
                                } else {
                                    "O arquivo mudou no disco.".to_owned()
                                };
                                draft.status = DraftStatus::Conflict;
                                draft.conflict = Some(FileConflict {
                                    reason,
                                    actual_version: file.version.clone(),
                                    disk_content: if file.binary {
                                        None
                                    } else {
                                        Some(file.content.clone())
                                    },
                                    disk_truncated: file.truncated,
                                    disk_binary: file.binary,
                                    disk_utf8_valid: file.utf8_valid,
                                });
                                draft.show_diff = true;
                            }
                            if self.selected_files.get(&ws).map(String::as_str)
                                == Some(path.as_str())
                                && self.focused_workspace().as_deref() == Some(ws.as_str())
                            {
                                self.ws_file = Some(Arc::new(file));
                                self.ws_file_ws = Some(ws);
                                self.ws_file_error = None;
                            }
                        } else if self.selected_files.get(&ws).map(String::as_str)
                            == Some(path.as_str())
                            && self.focused_workspace().as_deref() == Some(ws.as_str())
                        {
                            self.ws_file = Some(Arc::new(file));
                            self.ws_file_ws = Some(ws);
                            self.ws_file_error = None;
                        }
                    }
                    Err(err) => {
                        let msg = trf!(
                            "Resposta inválida do daemon ao ler arquivo: {}",
                            "Invalid response from daemon reading file: {}",
                            err
                        );
                        if let Some(draft) = self.file_drafts.get_mut(&key) {
                            draft.error = Some(msg);
                        } else if self.selected_files.get(&ws).map(String::as_str)
                            == Some(path.as_str())
                            && self.focused_workspace().as_deref() == Some(ws.as_str())
                        {
                            self.ws_file = None;
                            self.ws_file_ws = Some(ws);
                            self.ws_file_error = Some(msg);
                        }
                    }
                }
            }
            Request::WsFileWrite {
                ws,
                orig_path,
                target_path,
                save_id,
                create_new,
            } => match serde_json::from_value::<FileWriteResult>(result) {
                Ok(outcome) => {
                    self.apply_file_write_result(
                        ws,
                        orig_path,
                        target_path,
                        save_id,
                        create_new,
                        outcome,
                    );
                }
                Err(err) => {
                    let key = (ws.clone(), orig_path.clone());
                    let msg = trf!(
                        "Resposta inválida do daemon ao salvar arquivo: {}",
                        "Invalid response from daemon saving file: {}",
                        err
                    );
                    if let Some(draft) = self.file_drafts.get_mut(&key)
                        && draft.save_id == Some(save_id)
                    {
                        draft.saving = false;
                        draft.save_id = None;
                        draft.save_content = None;
                        if create_new {
                            draft.save_as_error = Some(msg);
                        } else {
                            draft.error = Some(msg);
                        }
                    }
                    if self.closing_save_ids.remove(&save_id) && self.close_pending {
                        self.close_pending = false;
                        self.closing_save_ids.clear();
                        self.close_focus_target = Some(key);
                    }
                }
            },
            Request::Branches(project) => {
                if let Ok(branches) = serde_json::from_value(result) {
                    self.branches.insert(project, branches);
                }
            }
            Request::WsCreated => {
                self.error = None;
                if let Ok(ws) = serde_json::from_value::<Workspace>(result) {
                    self.workspace = Some(ws.id.clone());
                    let worktree = ws.is_worktree;
                    self.workspaces.push(ws);
                    self.sync_visible();
                    // A branch escolhida abre já como um card de conversa.
                    if worktree {
                        self.new_default_thread();
                    }
                } else {
                    self.refresh();
                }
            }
            Request::WsSwitched(project) => {
                self.error = None;
                self.refresh();
                self.refresh_branches(project);
            }
            Request::WsRemoved => {
                self.error = None;
                self.refresh();
            }
            Request::Skills => {
                if let Ok(skills) = serde_json::from_value::<Vec<ChatCommand>>(result) {
                    self.skills = skills;
                }
            }
            Request::BrowserData => self.apply_browser_data(result),
            Request::BrowserImport => self.finish_browser_import(Ok(result)),
            Request::BrowserClear => self.finish_browser_clear(None),
            Request::BotAccess => self.apply_bot_access(result),
            Request::Official => {
                let next: Vec<OfficialPlugin> = serde_json::from_value(result).unwrap_or_default();
                if next == self.official {
                    return false;
                }
                self.official = next;
                self.refresh_browser_data();
                if !self.browser_live() {
                    self.stop_browser_stream();
                }
            }
            Request::Plugins => {
                let next: Vec<PluginInfo> = serde_json::from_value(result).unwrap_or_default();
                if next == self.plugins {
                    return false;
                }
                self.plugins = next;
                self.sync_visible();
                self.open_startup_blocks();
                self.call(
                    Request::Skills,
                    "acp.skills",
                    json!({"workspace_id": self.workspace}),
                );
            }
            Request::GithubInstall => {
                self.github_busy = false;
                self.github_installed = Some(result);
                self.call(Request::Plugins, "plugin.list", json!({}));
            }
            Request::GithubCheck => {
                self.github_busy = false;
                self.github_updates = result.as_array().cloned().unwrap_or_default();
            }
            Request::GithubUpdate => {
                self.github_busy = false;
                self.call(Request::Plugins, "plugin.list", json!({}));
                self.github_check();
            }
            Request::GithubEnable => {
                self.github_busy = false;
                self.github_installed = None;
                self.call(Request::Plugins, "plugin.list", json!({}));
            }
            Request::Orchestrators => {
                let next: Vec<OrchestratorSpec> =
                    serde_json::from_value(result).unwrap_or_default();
                if next == self.orchestrators {
                    return false;
                }
                self.apply_orchestrators(next);
            }
            Request::Memories => {
                let next: Vec<MemoryEntry> = serde_json::from_value(result).unwrap_or_default();
                self.memory_error = None;
                if next == self.memories {
                    return false;
                }
                self.memories = next;
            }
            Request::MemoryMutate => {
                self.memory_error = None;
                self.call(Request::Memories, "memory.list", json!({}));
            }
            Request::VaultStatus => {
                if let Ok(status) = serde_json::from_value::<VaultBackendStatus>(result) {
                    self.vault_status = status;
                }
            }
            Request::VaultList => {
                if let Ok(entries) = serde_json::from_value::<Vec<VaultEntry>>(result) {
                    self.vault_entries = entries;
                    self.vault_error = None;
                }
            }
            Request::VaultAudit => {
                if let Ok(audit) = serde_json::from_value::<Vec<VaultAuditEntry>>(result) {
                    self.vault_audit = audit;
                }
            }
            Request::VaultMutate => {
                self.vault_error = None;
                self.call(Request::VaultStatus, "vault.status", json!({}));
                self.call(Request::VaultList, "vault.list", json!({}));
                self.call(Request::VaultAudit, "vault.audit", json!({ "limit": 50 }));
            }
            Request::VaultPendingApprovals => {
                self.pending_vault_approvals.clear();
                crate::blocks::credentials::zeroize_map(&mut self.vault_tokens);
                let mut result = result;
                if let Some(list) = result.as_array_mut() {
                    for item in list {
                        if let Ok(req) =
                            serde_json::from_value::<VaultApprovalRequest>(item["request"].take())
                        {
                            if let Value::String(tok) = item["auth_token"].take() {
                                self.vault_tokens.insert(req.request_id.clone(), tok);
                            }
                            self.pending_vault_approvals
                                .entry(req.thread_id.clone())
                                .or_default()
                                .push(req);
                        }
                    }
                }
                link::zeroize_json(&mut result);
            }
            Request::PluginBlocks => {
                if let Ok(blocks) = serde_json::from_value::<Vec<PluginBlockInstance>>(result) {
                    self.plugin_blocks = blocks;
                    self.blocks_loaded = true;
                    self.sync_visible();
                    self.open_startup_blocks();
                }
            }
            Request::PluginStatusItems => {
                if let Ok(items) = serde_json::from_value::<Vec<PluginStatusItem>>(result) {
                    self.plugin_status_items = items;
                }
            }
            Request::PluginBlockOpened => {
                self.error = None;
                if let Ok(inst) = serde_json::from_value::<PluginBlockInstance>(result) {
                    if inst.kind == "tui" {
                        if let Some(tid) = inst.terminal_id {
                            self.preferred_active = Some(tid.clone());
                            self.active = Some(tid.clone());
                            self.focused = Some(tid);
                            self.refresh();
                        }
                    } else {
                        let place = self.place_for(&inst.plugin_id, &inst.block_id);
                        let id = inst.id.clone();
                        let ws = inst.workspace_id.clone();
                        // O primeiro `ui/update` pode ter chegado antes desta resposta.
                        if !self.plugin_blocks.iter().any(|b| b.id == id) {
                            self.plugin_blocks.push(inst);
                        }
                        if place == dock::Place::Tab {
                            self.focus_new_tab(&id, ws.or_else(|| self.workspace.clone()));
                        } else {
                            self.dock_active.insert(place, id);
                            self.sync_visible();
                        }
                    }
                }
            }
            Request::Attention => return self.set_attention(result),
            Request::Other => return false,
        }
        true
    }

    fn set_attention(&mut self, mut params: Value) -> bool {
        let Ok(items) = serde_json::from_value::<Vec<AttentionItem>>(params["items"].take()) else {
            return false;
        };
        let questions_changed = items
            .iter()
            .filter(|item| item.kind == AttentionKind::Question)
            .ne(self
                .attention
                .iter()
                .filter(|item| item.kind == AttentionKind::Question));
        if questions_changed {
            // Atenção também recebe perguntas de conversas ainda sem assinatura de acp.event.
            self.call(
                Request::PendingQuestions,
                "acp.pending_questions",
                json!({}),
            );
        }
        self.attention = items;
        self.attention_loaded = true;
        true
    }

    fn send_presence(&mut self) {
        let (focused, floating, focused_terminal) = self.presence.clone();
        self.call(
            Request::Attention,
            "ui.presence",
            json!({
                "focused": focused,
                "floating": floating,
                "focused_terminal": focused_terminal,
                "notify": self.notify.0,
                "sound": self.notify.1,
                "language": if flux_protocol::i18n::is_english() { "en" } else { "pt-BR" },
            }),
        );
    }

    /// Avisa o daemon que o idioma mudou.
    pub fn language_changed(&mut self) {
        if self.connected {
            self.send_presence();
        }
    }

    pub fn set_notifications(&mut self, show: bool, sound: bool) {
        if self.notify != (show, sound) {
            self.notify = (show, sound);
            if self.connected {
                self.send_presence();
            }
        }
    }

    pub fn set_presence(
        &mut self,
        focused: bool,
        floating: bool,
        focused_terminal: Option<String>,
    ) {
        let presence = (focused, floating, focused_terminal);
        if self.presence != presence {
            self.presence = presence;
            if self.connected {
                self.send_presence();
            }
        }
    }

    fn on_agent_event(&mut self, params: Value) {
        let id = params["thread_id"].as_str().unwrap_or_default().to_owned();
        let kind = params["kind"].as_str().unwrap_or_default();
        if kind == "bot_created"
            && let Ok(thread) = serde_json::from_value::<Thread>(params["data"]["thread"].clone())
        {
            if !self.bot_threads.iter().any(|bot| bot.id == thread.id) {
                self.bot_threads.push(thread.clone());
            }
            if !self.threads.iter().any(|existing| existing.id == thread.id) {
                self.threads.push(thread);
            }
            return;
        }
        if kind == "state"
            && let Ok(state) = serde_json::from_value::<AgentState>(params["data"]["state"].clone())
        {
            // O bot pode estar nas duas listas; as duas acompanham o estado.
            let mut found = false;
            for thread in self.threads.iter_mut().chain(self.bot_threads.iter_mut()) {
                if thread.id == id {
                    thread.state = state;
                    found = true;
                }
            }
            if found && state == AgentState::Done {
                self.refresh_review();
            }
        }
        if kind == "provider"
            && let Some(provider) = params["data"]["provider_id"].as_str()
            && let Some(thread) = self.threads.iter_mut().find(|t| t.id == id)
        {
            thread.provider_id = provider.to_owned();
        }
        if kind == "question_opened"
            && let Ok(req) =
                serde_json::from_value::<QuestionRequest>(params["data"]["request"].clone())
        {
            self.pending_questions.insert(req.thread_id.clone(), req);
            return;
        }
        if kind == "question_resolved"
            && let Ok(resp) =
                serde_json::from_value::<QuestionResponse>(params["data"]["response"].clone())
        {
            let target_thread = params["data"]["thread_id"].as_str().unwrap_or(&id);
            if self
                .pending_questions
                .get(target_thread)
                .is_some_and(|r| r.request_id == resp.request_id)
            {
                self.pending_questions.remove(target_thread);
            }
            let log = self
                .answered_questions
                .entry(target_thread.to_owned())
                .or_default();
            if !log.iter().any(|r| r.request_id == resp.request_id) {
                self.answered_question_times
                    .entry(resp.request_id.clone())
                    .or_insert_with(Instant::now);
                log.push(resp);
            }
            return;
        }
        if kind == "credential_opened"
            && let Ok(req) =
                serde_json::from_value::<CredentialRequest>(params["data"]["request"].clone())
        {
            let list = self
                .pending_credentials
                .entry(req.thread_id.clone())
                .or_default();
            if !list.iter().any(|r| r.request_id == req.request_id) {
                list.push(req);
            }
            // Busca `auth_token` exclusivamente pelo canal privado herdado (`--ui-fd`).
            if self.ui_privileged {
                self.call(
                    Request::PendingCredentials,
                    "acp.pending_credentials",
                    json!({}),
                );
            }
            return;
        }
        if kind == "credential_updated" {
            let target_thread = params["data"]["thread_id"].as_str().unwrap_or(&id);
            let request_id = params["data"]["request_id"].as_str().unwrap_or_default();
            if let Ok(status) =
                serde_json::from_value::<CredentialStatus>(params["data"]["status"].clone())
                && let Some(list) = self.pending_credentials.get_mut(target_thread)
                && let Some(req) = list.iter_mut().find(|r| r.request_id == request_id)
            {
                req.status = status;
            }
            return;
        }
        if kind == "credential_resolved"
            && let Ok(resp) =
                serde_json::from_value::<CredentialResponse>(params["data"]["response"].clone())
        {
            let target_thread = resp.thread_id.clone();
            let (purpose, destination) = self
                .pending_credentials
                .get(&target_thread)
                .and_then(|list| list.iter().find(|r| r.request_id == resp.request_id))
                .map(|r| (r.purpose.clone(), r.destination.clone()))
                .unwrap_or_else(|| (tr!("Credenciais", "Credentials").into(), String::new()));
            if let Some(mut tok) = self.credential_tokens.remove(&resp.request_id) {
                crate::blocks::credentials::zeroize_string(&mut tok);
            }
            if let Some(list) = self.pending_credentials.get_mut(&target_thread) {
                list.retain(|r| r.request_id != resp.request_id);
                if list.is_empty() {
                    self.pending_credentials.remove(&target_thread);
                }
            }
            let log = self.resolved_credentials.entry(target_thread).or_default();
            if !log.iter().any(|(_, _, r)| r.request_id == resp.request_id) {
                log.push((purpose, destination, resp));
            }
            return;
        }
        if kind == "worktree_approval_requested"
            && let Ok(req) =
                serde_json::from_value::<WorktreeApprovalRequest>(params["data"]["request"].clone())
        {
            let list = self
                .pending_worktrees
                .entry(req.thread_id.clone())
                .or_default();
            if !list.iter().any(|r| r.request_id == req.request_id) {
                list.push(req);
            }
            return;
        }
        if kind == "worktree_approval_resolved" {
            let target_thread = params["data"]["thread_id"].as_str().unwrap_or(&id);
            let request_id = params["data"]["request_id"].as_str().unwrap_or_default();
            if let Some(list) = self.pending_worktrees.get_mut(target_thread) {
                list.retain(|r| r.request_id != request_id);
                if list.is_empty() {
                    self.pending_worktrees.remove(target_thread);
                }
            }
            return;
        }
        if matches!(kind, "followup_updated" | "followup_completed")
            && let Ok(task) = serde_json::from_value::<FollowupTask>(params["data"]["task"].clone())
        {
            self.upsert_followup(task);
            return;
        }
        if kind == "queue_updated" {
            if let Ok(items) =
                serde_json::from_value::<Vec<QueuedPrompt>>(params["data"]["items"].clone())
            {
                if items.is_empty() {
                    self.queued_prompts.remove(&id);
                } else {
                    self.queued_prompts.insert(id.clone(), items);
                }
            }
            return;
        }
        if matches!(
            kind,
            "subagent_started" | "subagent_updated" | "subagent_completed"
        ) && let Ok(info) =
            serde_json::from_value::<SubagentInfo>(params["data"]["subagent"].clone())
        {
            self.upsert_subagent(info);
            if kind == "subagent_completed" {
                self.refresh_review();
            }
            return;
        }
        if kind == "resync" {
            let request = json!({"thread_id": id});
            self.call(Request::History(id), "acp.thread_history", request);
        } else if let Some(chat) = self.chats.get_mut(&id) {
            let turn = params["turn"].as_u64().unwrap_or_default() as u32;
            chat.apply(kind, turn, &params["data"]);
            if kind == "config_options"
                && !chat.config_options.is_empty()
                && let Some(pid) = self
                    .threads
                    .iter()
                    .find(|t| t.id == id)
                    .map(|t| t.provider_id.clone())
            {
                self.model_cache.insert(pid, chat.config_options.clone());
            }
        }
    }

    /// Conversas, terminais e blocos de plugins, na ordem das abas.
    pub fn all_tabs(&self) -> Vec<Tab> {
        let threads = self.threads.iter().map(|t| Tab {
            id: t.id.clone(),
            title: t.title.clone(),
            state: t.state,
            workspace_id: Some(t.workspace_id.clone()),
            chat: true,
            plugin: false,
        });
        let terminals = self
            .terminals
            .iter()
            .filter(|t| {
                self.login_terminal.as_deref() != Some(&t.id) && !self.is_sidebar_terminal(&t.id)
            })
            .map(|t| Tab {
                id: t.id.clone(),
                title: t.title.clone(),
                state: t.state,
                workspace_id: t.workspace_id.clone(),
                chat: false,
                plugin: false,
            });
        let pblocks = self.docked(dock::Place::Tab).into_iter().map(|b| Tab {
            id: b.id,
            title: b.title,
            state: AgentState::Idle,
            workspace_id: b.workspace_id,
            chat: false,
            plugin: true,
        });
        threads.chain(terminals).chain(pblocks).collect()
    }

    /// Projeto de um local; o checkout principal e as worktrees dividem a mesma pasta.
    pub fn project_of(&self, ws: Option<&str>) -> Option<&str> {
        let ws = ws?;
        self.workspaces
            .iter()
            .find(|w| w.id == ws)
            .map(|w| w.project_id.as_str())
    }

    /// As abas do projeto selecionado, de todas as branches.
    pub fn tabs(&self) -> Vec<Tab> {
        let project = self.project_of(self.workspace.as_deref());
        self.all_tabs()
            .into_iter()
            .filter(|t| {
                t.workspace_id == self.workspace
                    || (project.is_some() && self.project_of(t.workspace_id.as_deref()) == project)
            })
            .collect()
    }

    /// Workspace da aba atualmente focada (com fallback para o workspace selecionado).
    pub fn focused_workspace(&self) -> Option<String> {
        self.focused
            .as_deref()
            .and_then(|id| self.all_tabs().into_iter().find(|t| t.id == id))
            .and_then(|t| t.workspace_id)
            .or_else(|| self.workspace.clone())
    }

    /// Projeto correspondente ao workspace em foco (nunca usa `ws_id` como fallback durante carregamento).
    pub fn focused_project(&self) -> Option<String> {
        let ws_id = self.focused_workspace()?;
        self.workspaces
            .iter()
            .find(|w| w.id == ws_id)
            .map(|w| w.project_id.clone())
    }

    pub fn is_sidebar_terminal(&self, id: &str) -> bool {
        self.sidebar_terminals.values().any(|tid| tid == id)
    }

    pub fn sidebar_terminal_id(&self, ws_id: &str) -> Option<&str> {
        self.sidebar_terminals.get(ws_id).map(String::as_str)
    }

    pub(crate) fn reconcile_sidebar_terminals(&mut self, list_seq: u64) {
        let before = self.sidebar_terminals.len();
        let login = self.login_terminal.as_deref();
        let terminals = &self.terminals;
        let pane_slots = &self.pane_slots;
        let born_seq = &self.sidebar_terminal_born_seq;
        self.sidebar_terminals.retain(|ws_id, tid| {
            if login == Some(tid.as_str()) || pane_slots.iter().any(|s| s == tid) {
                return false;
            }
            if born_seq.get(tid).is_some_and(|born| *born >= list_seq) {
                return true;
            }
            terminals
                .iter()
                .any(|t| t.id == *tid && t.workspace_id.as_deref() == Some(ws_id.as_str()))
        });
        self.sidebar_terminal_born_seq.retain(|tid, born| {
            *born >= list_seq && self.sidebar_terminals.values().any(|v| v == tid)
        });
        if let Some(active_id) = &self.active_sidebar_terminal
            && !self.sidebar_terminals.values().any(|tid| tid == active_id)
        {
            self.active_sidebar_terminal = None;
        }
        if self.sidebar_terminals.len() != before {
            self.mark_prefs_dirty();
        }
    }

    fn next_sidebar_terminal_gen(&mut self, ws_id: &str) -> u64 {
        let entry = self
            .sidebar_terminal_gen
            .entry(ws_id.to_owned())
            .or_insert(0);
        *entry = entry.wrapping_add(1).max(1);
        *entry
    }

    fn can_attach_sidebar_terminal(&self, tid: &str) -> bool {
        self.sidebar_terminal_attach_backoff
            .get(tid)
            .is_none_or(|(retry_at, _)| Instant::now() >= *retry_at)
    }

    /// Mantém anexada apenas a sessão PTY do workspace visível no painel direito,
    /// destacando (`terminal.detach`) ao ocultar ou trocar sem encerrar o PTY no daemon.
    /// Aguarda `terminals_loaded` e reconciliação antes de enviar `attach` ou `create`.
    pub fn sync_sidebar_terminal(&mut self, wanted: bool) {
        self.sidebar_terminal_wanted = wanted;
        let target_ws = wanted.then(|| self.focused_workspace()).flatten();
        let target_tid = target_ws
            .as_deref()
            .and_then(|ws| self.sidebar_terminals.get(ws).cloned());

        if self.active_sidebar_terminal != target_tid {
            if let Some(old_id) = self.active_sidebar_terminal.take() {
                self.screens.remove(&old_id);
                self.sizes.remove(&old_id);
                if self.connected {
                    self.call(Request::Other, "terminal.detach", json!({"id": old_id}));
                }
            }
            if let Some(new_id) = target_tid.clone()
                && self.connected
                && self.terminals_loaded
                && self.can_attach_sidebar_terminal(&new_id)
            {
                self.active_sidebar_terminal = Some(new_id.clone());
                if !self.screens.contains_key(&new_id) {
                    self.screens.insert(new_id.clone(), Screen::default());
                    self.call(
                        Request::Attach(new_id.clone()),
                        "terminal.attach",
                        json!({"id": new_id, "grid": true}),
                    );
                }
            }
        } else if let Some(cur_id) = target_tid
            && self.connected
            && self.terminals_loaded
            && !self.screens.contains_key(&cur_id)
            && self.can_attach_sidebar_terminal(&cur_id)
        {
            self.screens.insert(cur_id.clone(), Screen::default());
            self.call(
                Request::Attach(cur_id.clone()),
                "terminal.attach",
                json!({"id": cur_id, "grid": true}),
            );
        }

        if let Some(ws) = target_ws
            && self.connected
            && self.terminals_loaded
            && !self.sidebar_terminals.contains_key(&ws)
            && !self.sidebar_terminal_creating.contains_key(&ws)
            && !self.sidebar_terminal_errors.contains_key(&ws)
        {
            let req_gen = self.next_sidebar_terminal_gen(&ws);
            self.sidebar_terminal_creating.insert(ws.clone(), req_gen);
            self.call(
                Request::SidebarTerminal(ws.clone(), req_gen),
                "terminal.create",
                json!({"workspace_id": ws}),
            );
        }
    }

    pub fn restart_sidebar_terminal(&mut self, ws_id: &str) {
        // Invalida imediatamente qualquer `terminal.create` anterior em voo.
        let req_gen = self.next_sidebar_terminal_gen(ws_id);
        if let Some(old_id) = self.sidebar_terminals.remove(ws_id) {
            if self.active_sidebar_terminal.as_deref() == Some(old_id.as_str()) {
                self.active_sidebar_terminal = None;
            }
            self.screens.remove(&old_id);
            self.sizes.remove(&old_id);
            self.sidebar_terminal_attach_backoff.remove(&old_id);
            self.terminals.retain(|t| t.id != old_id);
            if self.connected {
                self.call(Request::Other, "terminal.kill", json!({"id": old_id}));
            }
            self.mark_prefs_dirty();
        }
        self.sidebar_terminal_errors.remove(ws_id);
        self.sidebar_terminal_creating.remove(ws_id);
        if self.connected {
            self.sidebar_terminal_wanted = true;
            self.sidebar_terminal_creating
                .insert(ws_id.to_owned(), req_gen);
            self.call(
                Request::SidebarTerminal(ws_id.to_owned(), req_gen),
                "terminal.create",
                json!({"workspace_id": ws_id}),
            );
        }
    }

    pub fn retry_sidebar_terminal(&mut self, ws_id: &str) {
        self.sidebar_terminal_errors.remove(ws_id);
        if let Some(tid) = self.sidebar_terminals.get(ws_id).cloned() {
            self.sidebar_terminal_attach_backoff.remove(&tid);
        }
        if self.sidebar_terminal_wanted {
            self.sync_sidebar_terminal(true);
        }
    }

    pub fn visible(&self) -> Vec<String> {
        let all = self.all_tabs();
        let ws_tabs = self.tabs();
        let target = self.pane_count.clamp(1, 4) as usize;
        resolve_visible_panes(
            &all,
            &ws_tabs,
            &self.pane_slots,
            self.active.as_deref(),
            target,
        )
    }

    pub(super) fn mark_prefs_dirty(&mut self) {
        self.prefs_rev = self.prefs_rev.wrapping_add(1);
    }

    /// Coloca uma aba recém-criada no painel atualmente focado e garante foco imediato.
    fn focus_new_tab(&mut self, id: &str, workspace_id: Option<String>) {
        self.workspace = workspace_id;
        self.preferred_active = None;
        let current = self.visible();
        if !current.iter().any(|v| v == id) {
            let mut slots = current;
            replace_focused_slot(&mut slots, self.focused.as_deref(), id);
            self.pane_slots = slots;
        }
        self.active = Some(id.to_owned());
        self.focused = Some(id.to_owned());
        self.sync_visible();
        self.mark_prefs_dirty();
    }

    /// Mantém uma assinatura de células apenas para o que está na tela.
    fn sync_visible(&mut self) {
        let tabs = self.tabs();
        if let Some(pref) = self.preferred_active.clone()
            && tabs.iter().any(|t| t.id == pref)
        {
            let mut slots = self.visible();
            if !slots.iter().any(|s| s == &pref) {
                replace_focused_slot(&mut slots, self.focused.as_deref(), &pref);
                self.pane_slots = slots;
            }
            self.active = Some(pref.clone());
            self.focused = Some(pref);
            self.preferred_active = None;
        }
        if !tabs.iter().any(|t| Some(&t.id) == self.active.as_ref()) {
            self.active = tabs.first().map(|t| t.id.clone());
        }
        let visible = self.visible();
        if !visible.is_empty() {
            self.pane_slots = visible.clone();
        } else if self.pane_count <= 1 {
            self.pane_slots.clear();
            self.focused = None;
        }
        if !self.focused.as_ref().is_some_and(|id| visible.contains(id)) {
            self.focused = visible.first().cloned();
        }
        let hidden: Vec<String> = self
            .screens
            .keys()
            .filter(|id| {
                !visible.contains(id)
                    && self.login_terminal.as_deref() != Some(id)
                    && self.active_sidebar_terminal.as_deref() != Some(id)
            })
            .cloned()
            .collect();
        for id in hidden {
            self.screens.remove(&id);
            self.sizes.remove(&id);
            self.call(Request::Other, "terminal.detach", json!({"id": id}));
        }
        for id in visible {
            if self.threads.iter().any(|t| t.id == id) {
                if !self.chats.contains_key(&id) {
                    self.chats.insert(id.clone(), Chat::default());
                    let params = json!({"thread_id": id});
                    self.call(Request::History(id), "acp.thread_history", params);
                }
            } else if self.plugin_blocks.iter().any(|b| b.id == id) {
                // Blocos declarativos de plugins recebem atualizações por push `plugin.event`.
            } else if !self.screens.contains_key(&id) {
                self.screens.insert(id.clone(), Screen::default());
                let params = json!({"id": id, "grid": true});
                self.call(Request::Attach(id), "terminal.attach", params);
            }
        }
    }

    fn reset_review_for_workspace(&mut self) {
        self.ws_status = Arc::new(WorkspaceStatus::default());
        self.ws_files = Arc::new(Vec::new());
        self.ws_diff_rows = Arc::new(Vec::new());
        self.ws_diff_path = None;
        self.ws_file = None;
        self.ws_file_ws = None;
        self.ws_file_error = None;
        self.refresh_review();
        if let Some(ws) = self.focused_workspace()
            && let Some(path) = self.selected_files.get(&ws).cloned()
        {
            let seq = self.alloc_file_seq();
            self.call(
                Request::WsFile(ws.clone(), path.clone(), seq),
                "workspace.file_read",
                json!({"workspace_id": ws, "path": path}),
            );
        }
        self.call(
            Request::Skills,
            "acp.skills",
            json!({"workspace_id": self.focused_workspace()}),
        );
    }

    pub fn select_workspace(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        let prev_ws = self.focused_workspace();
        self.workspace = id.clone();
        // Outra branch do mesmo projeto: vai para a conversa dela.
        self.preferred_active = (prev_ws != id)
            .then(|| self.all_tabs().into_iter().find(|t| t.workspace_id == id))
            .flatten()
            .map(|t| t.id);
        // Com vários painéis abertos, clicar em outro projeto na sidebar coloca uma aba dele
        // no painel focado, preservando os outros projetos nos demais painéis.
        if self.pane_count > 1
            && let Some(first) = self.all_tabs().into_iter().find(|t| t.workspace_id == id)
        {
            let mut slots = self.visible();
            if slots.iter().any(|s| s == &first.id) {
                self.focused = Some(first.id.clone());
            } else {
                replace_focused_slot(&mut slots, self.focused.as_deref(), &first.id);
                self.pane_slots = slots;
                self.active = Some(first.id.clone());
                self.focused = Some(first.id);
            }
        }
        self.sync_visible();
        self.mark_prefs_dirty();
        if self.focused_workspace() != prev_ws {
            self.reset_review_for_workspace();
        }
        cx.notify();
    }

    pub fn ensure_files(&mut self) {
        if !self.ws_files.is_empty() {
            return;
        }
        if let Some(ws) = self.focused_workspace() {
            self.call(
                Request::WsFiles,
                "workspace.files",
                json!({"workspace_id": ws}),
            );
        }
    }

    pub fn refresh_review(&mut self) {
        let Some(ws) = self.focused_workspace() else {
            return;
        };
        self.call(
            Request::WsStatus(ws.clone()),
            "workspace.status",
            json!({"workspace_id": ws}),
        );
        self.call(
            Request::WsFiles,
            "workspace.files",
            json!({"workspace_id": ws}),
        );
        self.select_diff_file(None);
        if let Some(path) = self.selected_files.get(&ws).cloned() {
            let seq = self.alloc_file_seq();
            self.call(
                Request::WsFile(ws, path.clone(), seq),
                "workspace.file_read",
                json!({"workspace_id": self.focused_workspace(), "path": path}),
            );
        }
    }

    pub fn rename_tab(&mut self, id: &str, title: &str, cx: &mut Context<Self>) {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return;
        }
        let clean: String = trimmed.chars().take(80).collect();
        if let Some(t) = self.threads.iter_mut().find(|t| t.id == id) {
            t.title = clean.clone();
            self.call(
                Request::Other,
                "acp.thread_rename",
                json!({ "thread_id": id, "title": clean }),
            );
            cx.notify();
            return;
        }
        if let Some(t) = self.terminals.iter_mut().find(|t| t.id == id) {
            t.title = clean;
            cx.notify();
        }
    }

    /// Mantém o painel de alterações em dia com o que acontece fora do app.
    pub fn poll_changes(&mut self) {
        self.poll_git_flow();
        let waiting = self
            .pending
            .values()
            .any(|r| matches!(r, Request::WsStatus(_) | Request::WsDiff(..)));
        let Some(ws) = self.focused_workspace() else {
            return;
        };
        if !self.connected || waiting {
            return;
        }
        let params = json!({"workspace_id": ws});
        self.call(Request::WsStatus(ws), "workspace.status", params);
        self.select_diff_file(self.ws_diff_path.clone());
    }

    pub fn select_diff_file(&mut self, path: Option<String>) {
        let Some(ws) = self.focused_workspace() else {
            return;
        };
        let mut params = json!({"workspace_id": ws});
        if let Some(rel) = &path {
            params["path"] = json!(rel);
        }
        self.diff_seq = self.diff_seq.wrapping_add(1);
        self.call(
            Request::WsDiff(path, self.diff_seq),
            "workspace.diff",
            params,
        );
    }

    fn alloc_file_seq(&mut self) -> u64 {
        self.next_file_seq = self.next_file_seq.wrapping_add(1);
        self.next_file_seq
    }

    pub fn workspace_has_drafts(&self, ws_id: &str) -> bool {
        self.file_drafts.keys().any(|(ws, _)| ws == ws_id)
    }

    pub fn open_file(&mut self, path: String) {
        let Some(ws) = self.focused_workspace() else {
            return;
        };
        self.selected_files.insert(ws.clone(), path.clone());
        self.ws_file_error = None;
        if self.ws_file_ws.as_deref() != Some(ws.as_str())
            || self.ws_file.as_ref().map(|f| f.path.as_str()) != Some(path.as_str())
        {
            self.ws_file = None;
            self.ws_file_ws = Some(ws.clone());
        }
        let seq = self.alloc_file_seq();
        self.call(
            Request::WsFile(ws.clone(), path.clone(), seq),
            "workspace.file_read",
            json!({"workspace_id": ws, "path": path}),
        );
    }

    pub fn active_file_key(&self) -> Option<(String, String)> {
        let ws = self.focused_workspace()?;
        let path = self.selected_files.get(&ws)?.clone();
        Some((ws, path))
    }

    /// `true` somente quando o arquivo selecionado monta o `Editor` editável (não readonly/binário/truncado/UTF-8 inválido).
    pub fn has_editable_file(&self) -> bool {
        let Some((ws, path)) = self.active_file_key() else {
            return false;
        };
        self.draft_for(&ws, &path).is_some()
            || (self.ws_file_ws.as_deref() == Some(ws.as_str())
                && self
                    .ws_file
                    .as_ref()
                    .is_some_and(|fc| fc.path == path && fc.is_editable()))
    }

    pub fn draft_for(&self, ws: &str, path: &str) -> Option<&FileDraft> {
        self.file_drafts.get(&(ws.to_owned(), path.to_owned()))
    }

    pub fn active_draft(&self) -> Option<&FileDraft> {
        let (ws, path) = self.active_file_key()?;
        self.file_drafts.get(&(ws, path))
    }

    pub fn has_unsaved_drafts(&self) -> bool {
        !self.file_drafts.is_empty()
    }

    pub fn unsaved_drafts(&self) -> Vec<&FileDraft> {
        let mut list: Vec<&FileDraft> = self.file_drafts.values().collect();
        list.sort_by(|a, b| {
            a.workspace_id
                .cmp(&b.workspace_id)
                .then(a.path.cmp(&b.path))
        });
        list
    }

    /// Rascunhos cujo workspace não está mais presente em `self.workspaces`
    /// (por exemplo, após remoção externa). Mantidos em memória para recuperação/exportação.
    pub fn orphaned_drafts(&self) -> Vec<&FileDraft> {
        let mut list: Vec<&FileDraft> = self
            .file_drafts
            .values()
            .filter(|d| !self.workspaces.iter().any(|w| w.id == d.workspace_id))
            .collect();
        list.sort_by(|a, b| {
            a.workspace_id
                .cmp(&b.workspace_id)
                .then(a.path.cmp(&b.path))
        });
        list
    }

    /// Encerra o daemon atual para que o loop de reconexão (`Link`) suba um novo
    /// `flux-daemon` com canal privado `--ui-fd`, preservando todos os rascunhos em memória.
    pub fn restart_daemon_for_ui_auth(&mut self) {
        if !self.connected {
            return;
        }
        self.call(Request::Other, "daemon.shutdown", json!({}));
    }

    pub fn update_draft(&mut self, ws: &str, path: &str, new_text: String) {
        let key = (ws.to_owned(), path.to_owned());
        if let Some(draft) = self.file_drafts.get_mut(&key) {
            if draft.content == new_text {
                return;
            }
            draft.content = new_text;
            draft.error = None;
            if draft.status == DraftStatus::Unsaved
                && !draft.saving
                && draft.content == draft.base_content
            {
                self.file_drafts.remove(&key);
            }
            return;
        }
        let Some(fc) = self.ws_file.as_ref() else {
            return;
        };
        if self.ws_file_ws.as_deref() != Some(ws)
            || fc.path != path
            || !fc.is_editable()
            || new_text == fc.content
        {
            return;
        }
        let Some(base_version) = fc.version.clone() else {
            return;
        };
        self.file_drafts.insert(
            key,
            FileDraft {
                workspace_id: ws.to_owned(),
                path: path.to_owned(),
                base_version,
                base_content: fc.content.clone(),
                content: new_text,
                status: DraftStatus::Unsaved,
                conflict: None,
                error: None,
                saving: false,
                save_id: None,
                save_content: None,
                show_diff: true,
                save_as_open: false,
                save_as_error: None,
            },
        );
    }

    pub fn discard_draft(&mut self, ws: &str, path: &str) {
        let removed = self.file_drafts.remove(&(ws.to_owned(), path.to_owned()));
        // Ao descartar offline (ou com `ws_file` ausente/desatualizado), restaura `base_content`.
        if let Some(draft) = removed
            && self.selected_files.get(ws).map(String::as_str) == Some(path)
            && self.focused_workspace().as_deref() == Some(ws)
        {
            self.ws_file = Some(Arc::new(FileContent {
                path: draft.path,
                content: draft.base_content,
                truncated: false,
                binary: false,
                utf8_valid: true,
                version: Some(draft.base_version),
                readonly_reason: None,
            }));
            self.ws_file_ws = Some(ws.to_owned());
        }
        self.ws_file_error = None;
    }

    pub fn reload_file(&mut self, ws: &str, path: &str) {
        self.file_drafts.remove(&(ws.to_owned(), path.to_owned()));
        self.selected_files.insert(ws.to_owned(), path.to_owned());
        self.ws_file_error = None;
        let seq = self.alloc_file_seq();
        self.call(
            Request::WsFile(ws.to_owned(), path.to_owned(), seq),
            "workspace.file_read",
            json!({"workspace_id": ws, "path": path}),
        );
    }

    pub fn toggle_conflict_diff(&mut self, ws: &str, path: &str) {
        if let Some(draft) = self.file_drafts.get_mut(&(ws.to_owned(), path.to_owned())) {
            draft.show_diff = !draft.show_diff;
        }
    }

    pub fn set_save_as_open(&mut self, ws: &str, path: &str, open: bool) {
        if let Some(draft) = self.file_drafts.get_mut(&(ws.to_owned(), path.to_owned())) {
            draft.save_as_open = open;
            if open {
                draft.save_as_error = None;
            }
        }
    }

    pub fn save_draft(&mut self, ws: &str, path: &str) -> Option<u64> {
        let key = (ws.to_owned(), path.to_owned());
        let ws_exists = self.workspaces.iter().any(|w| w.id == ws);
        let (content, expected_version) = {
            let draft = self.file_drafts.get_mut(&key)?;
            if draft.status != DraftStatus::Unsaved || draft.saving {
                return None;
            }
            if !ws_exists {
                draft.error = Some(
                    tr!(
                        "Workspace removido — copie ou exporte o rascunho.",
                        "Workspace removed — copy or export the draft."
                    )
                    .into(),
                );
                return None;
            }
            if !self.connected {
                draft.error = Some(
                    tr!(
                        "Sem conexão com o daemon; rascunho preservado em memória.",
                        "No connection to the daemon; draft preserved in memory."
                    )
                    .into(),
                );
                return None;
            }
            if !self.ui_privileged {
                draft.error = Some(
                    tr!(
                        "Escrita disponível apenas no canal privado da interface.",
                        "Writing is only available on the UI private channel."
                    )
                    .into(),
                );
                return None;
            }
            if draft.content.len() > MAX_EDITOR_FILE_BYTES {
                draft.error = Some(
                    tr!(
                        "Conteúdo excede o limite de 512 KiB.",
                        "Content exceeds the 512 KiB limit."
                    )
                    .into(),
                );
                return None;
            }
            if draft.content.as_bytes().contains(&0) {
                draft.error = Some(
                    tr!(
                        "Conteúdo contém byte NUL (binário).",
                        "Content contains a NUL byte (binary)."
                    )
                    .into(),
                );
                return None;
            }
            self.next_save_id += 1;
            let save_id = self.next_save_id;
            draft.saving = true;
            draft.error = None;
            draft.save_id = Some(save_id);
            draft.save_content = Some(draft.content.clone());
            (draft.content.clone(), draft.base_version.clone())
        };
        let save_id = self.next_save_id;
        self.call(
            Request::WsFileWrite {
                ws: ws.to_owned(),
                orig_path: path.to_owned(),
                target_path: path.to_owned(),
                save_id,
                create_new: false,
            },
            "workspace.file_write",
            json!({
                "workspace_id": ws,
                "path": path,
                "content": content,
                "expected_version": expected_version,
                "create_new": false,
            }),
        );
        Some(save_id)
    }

    pub fn save_draft_as(&mut self, ws: &str, orig_path: &str, new_path: String) {
        let target = new_path.trim().to_owned();
        let key = (ws.to_owned(), orig_path.to_owned());
        let ws_exists = self.workspaces.iter().any(|w| w.id == ws);
        let content = {
            let Some(draft) = self.file_drafts.get_mut(&key) else {
                return;
            };
            if draft.saving {
                return;
            }
            if !ws_exists {
                draft.save_as_error = Some(
                    tr!(
                        "Workspace removido — copie ou exporte o rascunho.",
                        "Workspace removed — copy or export the draft."
                    )
                    .into(),
                );
                return;
            }
            if !self.connected {
                draft.save_as_error = Some(
                    tr!(
                        "Sem conexão com o daemon; rascunho preservado em memória.",
                        "No connection to the daemon; draft preserved in memory."
                    )
                    .into(),
                );
                return;
            }
            if !self.ui_privileged {
                draft.save_as_error = Some(
                    tr!(
                        "Escrita disponível apenas no canal privado da interface.",
                        "Writing is only available on the UI private channel."
                    )
                    .into(),
                );
                return;
            }
            if target.is_empty() {
                draft.save_as_error = Some(
                    tr!(
                        "Informe um caminho relativo válido.",
                        "Enter a valid relative path."
                    )
                    .into(),
                );
                return;
            }
            if draft.content.len() > MAX_EDITOR_FILE_BYTES {
                draft.save_as_error = Some(
                    tr!(
                        "Conteúdo excede o limite de 512 KiB.",
                        "Content exceeds the 512 KiB limit."
                    )
                    .into(),
                );
                return;
            }
            if draft.content.as_bytes().contains(&0) {
                draft.save_as_error = Some(
                    tr!(
                        "Conteúdo contém byte NUL (binário).",
                        "Content contains a NUL byte (binary)."
                    )
                    .into(),
                );
                return;
            }
            self.next_save_id += 1;
            draft.saving = true;
            draft.save_as_error = None;
            draft.save_id = Some(self.next_save_id);
            draft.save_content = Some(draft.content.clone());
            draft.content.clone()
        };
        let save_id = self.next_save_id;
        self.call(
            Request::WsFileWrite {
                ws: ws.to_owned(),
                orig_path: orig_path.to_owned(),
                target_path: target.clone(),
                save_id,
                create_new: true,
            },
            "workspace.file_write",
            json!({
                "workspace_id": ws,
                "path": target,
                "content": content,
                "create_new": true,
            }),
        );
    }

    pub(crate) fn apply_file_write_result(
        &mut self,
        ws: String,
        orig_path: String,
        target_path: String,
        save_id: u64,
        create_new: bool,
        outcome: FileWriteResult,
    ) {
        let key = (ws.clone(), orig_path.clone());
        match outcome {
            FileWriteResult::Saved { path, version } => {
                let mut saved_content = None;
                let mut unchanged_since_send = false;
                let mut remaining_after_save_as = None;
                if let Some(draft) = self.file_drafts.get_mut(&key)
                    && draft.save_id == Some(save_id)
                {
                    saved_content = draft.save_content.take();
                    draft.saving = false;
                    draft.save_id = None;
                    draft.error = None;
                    draft.save_as_error = None;
                    if let Some(ref saved) = saved_content {
                        unchanged_since_send = draft.content == *saved;
                        if create_new {
                            draft.save_as_open = false;
                            if !unchanged_since_send {
                                remaining_after_save_as =
                                    Some((draft.content.clone(), saved.clone()));
                            }
                        } else {
                            draft.base_version = version.clone();
                            draft.base_content = saved.clone();
                        }
                    }
                }
                if create_new {
                    let seq = self.alloc_file_seq();
                    self.last_write_seq.insert((ws.clone(), path.clone()), seq);
                    self.file_drafts.remove(&key);
                    if let Some((newer, base)) = remaining_after_save_as {
                        self.file_drafts.insert(
                            (ws.clone(), path.clone()),
                            FileDraft {
                                workspace_id: ws.clone(),
                                path: path.clone(),
                                base_version: version.clone(),
                                base_content: base,
                                content: newer,
                                status: DraftStatus::Unsaved,
                                conflict: None,
                                error: None,
                                saving: false,
                                save_id: None,
                                save_content: None,
                                show_diff: true,
                                save_as_open: false,
                                save_as_error: None,
                            },
                        );
                    }
                    self.selected_files.insert(ws.clone(), path.clone());
                    if let Some(content) = saved_content
                        && self.focused_workspace().as_deref() == Some(ws.as_str())
                    {
                        self.ws_file = Some(Arc::new(FileContent {
                            path: path.clone(),
                            content,
                            truncated: false,
                            binary: false,
                            utf8_valid: true,
                            version: Some(version.clone()),
                            readonly_reason: None,
                        }));
                        self.ws_file_ws = Some(ws.clone());
                        self.ws_file_error = None;
                    }
                    self.call(
                        Request::WsFiles,
                        "workspace.files",
                        json!({"workspace_id": ws}),
                    );
                    let _ = target_path;
                } else {
                    let seq = self.alloc_file_seq();
                    self.last_write_seq.insert(key.clone(), seq);
                    if unchanged_since_send {
                        self.file_drafts.remove(&key);
                    }
                    if let Some(content) = saved_content
                        && self.ws_file_ws.as_deref() == Some(ws.as_str())
                        && self.ws_file.as_ref().map(|f| f.path.as_str())
                            == Some(orig_path.as_str())
                    {
                        self.ws_file = Some(Arc::new(FileContent {
                            path,
                            content,
                            truncated: false,
                            binary: false,
                            utf8_valid: true,
                            version: Some(version),
                            readonly_reason: None,
                        }));
                    }
                    if self.closing_save_ids.remove(&save_id)
                        && self.close_pending
                        && self.closing_save_ids.is_empty()
                    {
                        self.close_pending = false;
                        if !self.has_unsaved_drafts() {
                            self.close_ready = true;
                        }
                    }
                }
                if self.focused_workspace().as_deref() == Some(ws.as_str()) {
                    self.call(
                        Request::WsStatus(ws.clone()),
                        "workspace.status",
                        json!({"workspace_id": ws}),
                    );
                }
            }
            FileWriteResult::Conflict {
                reason,
                actual_version,
                disk_content,
                disk_truncated,
                disk_binary,
                disk_utf8_valid,
                ..
            } => {
                if let Some(draft) = self.file_drafts.get_mut(&key) {
                    draft.saving = false;
                    draft.save_id = None;
                    draft.save_content = None;
                    draft.status = DraftStatus::Conflict;
                    draft.conflict = Some(FileConflict {
                        reason,
                        actual_version,
                        disk_content,
                        disk_truncated,
                        disk_binary,
                        disk_utf8_valid,
                    });
                    draft.show_diff = true;
                }
                if self.closing_save_ids.remove(&save_id) && self.close_pending {
                    self.close_pending = false;
                    self.closing_save_ids.clear();
                    self.close_focus_target = Some(key);
                }
            }
        }
    }

    pub fn begin_close_save(&mut self) -> bool {
        if self.file_drafts.is_empty() {
            self.close_ready = true;
            return true;
        }
        // Rascunhos de workspace removido nunca disparam `workspace.file_write`.
        if !self.orphaned_drafts().is_empty() {
            self.close_pending = false;
            self.close_focus_target = None;
            self.open_orphan_recovery = true;
            return false;
        }
        let ordered = self.unsaved_drafts();
        if let Some(conflict) = ordered.iter().find(|d| d.status == DraftStatus::Conflict) {
            self.close_focus_target = Some((conflict.workspace_id.clone(), conflict.path.clone()));
            self.close_pending = false;
            return false;
        }
        let entries: Vec<(String, String, Option<u64>)> = ordered
            .iter()
            .map(|d| {
                (
                    d.workspace_id.clone(),
                    d.path.clone(),
                    d.saving.then_some(d.save_id).flatten(),
                )
            })
            .collect();
        self.closing_save_ids.clear();
        let mut sync_error_target: Option<(String, String)> = None;
        for (ws, path, in_flight) in entries {
            if let Some(save_id) = in_flight {
                self.closing_save_ids.insert(save_id);
            } else if let Some(save_id) = self.save_draft(&ws, &path) {
                self.closing_save_ids.insert(save_id);
            } else if sync_error_target.is_none() {
                sync_error_target = Some((ws, path));
            }
        }
        if let Some(target) = sync_error_target {
            self.closing_save_ids.clear();
            self.close_pending = false;
            self.close_focus_target = Some(target);
            return false;
        }
        if self.closing_save_ids.is_empty() {
            if !self.has_unsaved_drafts() {
                self.close_ready = true;
                return true;
            }
            if let Some(first) = self.unsaved_drafts().first() {
                self.close_focus_target = Some((first.workspace_id.clone(), first.path.clone()));
            }
            self.close_pending = false;
            return false;
        }
        self.close_pending = true;
        false
    }

    pub fn discard_all_drafts_for_close(&mut self) {
        self.file_drafts.clear();
        self.closing_save_ids.clear();
        self.close_pending = false;
        self.close_focus_target = None;
        self.open_orphan_recovery = false;
        self.close_ready = true;
    }

    #[cfg(test)]
    pub(crate) fn take_sent_messages(&self) -> Vec<Value> {
        self.link.take_captured()
    }

    #[cfg(test)]
    pub(crate) fn last_sent_id(&self) -> u64 {
        self.next_id
    }

    #[cfg(test)]
    pub(crate) fn is_browser_watching(&self) -> bool {
        self.link.is_browser_watching()
    }

    #[cfg(test)]
    pub(crate) fn disconnect_for_test(&mut self, cx: &mut Context<Self>) {
        self.on_event(Event::Disconnected(None), cx);
    }

    pub fn create_worktree(&mut self, project_id: String, name: String) {
        self.call(
            Request::WsCreated,
            "workspace.create",
            json!({
                "project_id": project_id,
                "name": name,
                "use_worktree": true,
            }),
        );
    }

    /// Branches locais do projeto.
    pub fn refresh_branches(&mut self, project_id: String) {
        self.call(
            Request::Branches(project_id.clone()),
            "workspace.branches",
            json!({"project_id": project_id}),
        );
    }

    /// Troca a branch na pasta atual, sem criar worktree.
    pub fn switch_branch(&mut self, project_id: String, branch: String) {
        let Some(workspace_id) = self.workspace.clone() else {
            return;
        };
        self.call(
            Request::WsSwitched(project_id),
            "workspace.switch_branch",
            json!({"workspace_id": workspace_id, "branch": branch}),
        );
    }

    pub fn remove_workspace(&mut self, id: String, force: bool, cx: &mut Context<Self>) {
        if self.workspace_has_drafts(&id) {
            self.error = Some(
                tr!(
                    "Salve ou descarte os rascunhos deste workspace antes de removê-lo.",
                    "Save or discard this workspace's drafts before removing it."
                )
                .into(),
            );
            cx.notify();
            return;
        }
        self.workspaces.retain(|w| w.id != id);
        if self.workspace.as_deref() == Some(&id) {
            self.workspace = self.workspaces.first().map(|w| w.id.clone());
        }
        self.sync_visible();
        self.call(
            Request::WsRemoved,
            "workspace.remove",
            json!({"workspace_id": id, "force": force}),
        );
        cx.notify();
    }

    pub fn project_has_drafts(&self, project_id: &str) -> bool {
        self.workspaces
            .iter()
            .any(|w| w.project_id == project_id && self.workspace_has_drafts(&w.id))
    }

    /// Tira o projeto do Flux; nenhum arquivo é apagado. A tela só muda quando o daemon confirma.
    pub fn remove_project(
        &mut self,
        project_id: String,
        delete_credentials: bool,
        cx: &mut Context<Self>,
    ) {
        self.call(
            Request::WsRemoved,
            "project.remove",
            json!({
                "project_id": project_id,
                "force": true,
                "delete_credentials": delete_credentials,
            }),
        );
        cx.notify();
    }

    pub fn open_plugin_block(&mut self, plugin_id: &str, block_id: &str) {
        let blk_key = dock::key(plugin_id, block_id);
        if !self.open_blocks.contains(&blk_key) {
            self.open_blocks.push(blk_key);
            self.mark_prefs_dirty();
        }
        // Um painel por bloco: se já está aberto, só vem para a frente.
        let place = self.place_for(plugin_id, block_id);
        if place != dock::Place::Tab
            && let Some(open) = self
                .plugin_blocks
                .iter()
                .find(|b| b.plugin_id == plugin_id && b.block_id == block_id)
        {
            self.dock_active.insert(place, open.id.clone());
            return;
        }
        self.call(
            Request::PluginBlockOpened,
            "plugin.block_open",
            json!({
                "plugin_id": plugin_id,
                "block_id": block_id,
                "workspace_id": self.focused_workspace(),
            }),
        );
    }

    pub fn plugin_block_action(
        &mut self,
        block_instance_id: &str,
        action_id: &str,
        payload: Value,
    ) {
        if let Some(rest) = block_instance_id.strip_prefix("slot:")
            && let Some((plugin_id, slot)) = rest.split_once(':')
        {
            self.call(
                Request::Other,
                "plugin.slot_action",
                json!({
                    "plugin_id": plugin_id,
                    "slot": slot,
                    "action_id": action_id,
                    "payload": payload,
                }),
            );
            return;
        }
        self.call(
            Request::Other,
            "plugin.block_action",
            json!({
                "block_instance_id": block_instance_id,
                "action_id": action_id,
                "payload": payload,
            }),
        );
    }

    /// Envia snapshot ao vivo do Flux para plugins que ocupam slots ativos (com dedup).
    pub fn sync_slot_state(
        &mut self,
        active_slots: &BTreeMap<String, String>,
        review_open: bool,
        sidebar_collapsed: bool,
        sidebar_side: &str,
        tabbar_edge: &str,
    ) {
        if !self.connected || active_slots.is_empty() {
            return;
        }
        let valid_active: BTreeMap<&String, &String> = active_slots
            .iter()
            .filter(|(_, key)| {
                let Some((pid, sid)) = key.split_once('/') else {
                    return false;
                };
                self.plugins.iter().any(|p| {
                    p.id == pid
                        && p.state != PluginState::Disabled
                        && p.slots.iter().any(|s| s.id == sid)
                })
            })
            .collect();
        if valid_active.is_empty() {
            return;
        }
        let focused_ws = self.focused_workspace();
        let workspaces: Vec<Value> = self
            .workspaces
            .iter()
            .map(|w| {
                let name = self
                    .projects
                    .iter()
                    .find(|p| p.id == w.project_id && !w.is_worktree)
                    .map(|p| p.name.as_str())
                    .unwrap_or(&w.name);
                json!({
                    "id": w.id,
                    "project_id": w.project_id,
                    "name": name,
                    "branch": w.branch,
                    "is_worktree": w.is_worktree,
                    "active": focused_ws.as_deref() == Some(&w.id),
                })
            })
            .collect();
        let tabs: Vec<Value> = self
            .all_tabs()
            .into_iter()
            .map(|t| {
                let kind = if t.plugin {
                    "plugin"
                } else if t.chat {
                    "chat"
                } else {
                    "terminal"
                };
                json!({
                    "id": t.id,
                    "title": t.title,
                    "kind": kind,
                    "workspace_id": t.workspace_id,
                    "active": self.focused.as_deref() == Some(&t.id),
                    "busy": matches!(t.state, AgentState::Working | AgentState::WaitingApproval),
                })
            })
            .collect();
        let payload = json!({
            "active": valid_active,
            "state": {
                "workspaces": workspaces,
                "tabs": tabs,
                "focused_tab": self.focused,
                "pane_count": self.pane_count,
                "review_open": review_open,
                "sidebar_collapsed": sidebar_collapsed,
                "sidebar_side": sidebar_side,
                "tabbar_edge": tabbar_edge,
                "daemon_connected": self.connected,
            }
        });
        if self.last_slot_state_sent.as_ref() == Some(&payload) {
            return;
        }
        self.last_slot_state_sent = Some(payload.clone());
        self.call(Request::Other, "plugin.slot_state", payload);
    }

    /// Kill-switch (`Ctrl+Alt+Shift+R`): desativa apenas plugins de slot e limpa as árvores.
    pub fn disable_slot_plugins(&mut self, cx: &mut Context<Self>) {
        self.slot_roots.clear();
        self.last_slot_state_sent = None;
        self.call(Request::Other, "plugin.disable_slots", json!({}));
        self.call(Request::Plugins, "plugin.list", json!({}));
        cx.notify();
    }

    pub fn close_plugin_block(&mut self, block_instance_id: &str, cx: &mut Context<Self>) {
        if let Some(inst) = self
            .plugin_blocks
            .iter()
            .find(|b| b.id == block_instance_id)
        {
            let blk_key = dock::key(&inst.plugin_id, &inst.block_id);
            self.open_blocks.retain(|k| k != &blk_key);
            self.mark_prefs_dirty();
        }
        self.plugin_blocks.retain(|b| b.id != block_instance_id);
        self.sync_visible();
        self.call(
            Request::Other,
            "plugin.block_close",
            json!({"block_instance_id": block_instance_id}),
        );
        cx.notify();
    }

    pub fn plugin_command_exec(&mut self, plugin_id: &str, command_id: &str) {
        self.call(
            Request::Other,
            "plugin.command_exec",
            json!({
                "plugin_id": plugin_id,
                "command_id": command_id,
                "workspace_id": self.focused_workspace(),
            }),
        );
    }

    fn push_plugin_notification(&mut self, notif: PluginNotification) {
        let id = notif.id.clone();
        self.plugin_toasts.push((notif, Instant::now()));
        if self.plugin_toasts.len() > 3 {
            let overflow = self.plugin_toasts.len() - 3;
            self.plugin_toasts.drain(0..overflow);
        }
        self.pending_toast_timers.push(id);
    }

    pub fn dismiss_toast(&mut self, id: &str, cx: &mut Context<Self>) {
        let before = self.plugin_toasts.len();
        self.plugin_toasts.retain(|(n, _)| n.id != id);
        if self.plugin_toasts.len() != before {
            cx.notify();
        }
    }

    /// Atalhos de plugins habilitados sem conflito declarado pelo daemon.
    pub fn active_plugin_keybindings(&self) -> Vec<(String, PluginKeybindingSpec)> {
        active_keybindings_from(&self.plugins)
    }

    fn notify_focus_changed(&mut self) {
        if !self.connected {
            return;
        }
        let has_listener = self.plugins.iter().any(|p| {
            p.state != PluginState::Disabled && p.events.iter().any(|e| e == "focus.changed")
        });
        if !has_listener {
            return;
        }
        let next = (self.focused_workspace(), self.focused.clone());
        if self.last_focus_sent.as_ref() == Some(&next) {
            return;
        }
        self.last_focus_sent = Some(next.clone());
        self.call(
            Request::Other,
            "plugin.focus_changed",
            json!({
                "workspace_id": next.0,
                "tab_id": next.1,
            }),
        );
    }

    pub fn plugin_enable(&mut self, plugin_id: &str) {
        self.call(
            Request::Other,
            "plugin.enable",
            json!({"plugin_id": plugin_id}),
        );
        self.call(Request::Plugins, "plugin.list", json!({}));
    }

    pub fn plugin_disable(&mut self, plugin_id: &str) {
        self.call(
            Request::Other,
            "plugin.disable",
            json!({"plugin_id": plugin_id}),
        );
        self.call(Request::Plugins, "plugin.list", json!({}));
        self.call(Request::PluginBlocks, "plugin.blocks", json!({}));
    }

    pub fn plugin_restart(&mut self, plugin_id: &str) {
        self.call(
            Request::Other,
            "plugin.restart",
            json!({"plugin_id": plugin_id}),
        );
        self.call(Request::Plugins, "plugin.list", json!({}));
    }

    pub fn official_call(&mut self, method: &str, params: Value) {
        self.call(Request::Official, method, params);
    }

    pub fn plugin_reload(&mut self) {
        self.call(Request::Plugins, "plugin.reload", json!({}));
    }

    pub fn github_install(&mut self, url: &str) {
        if self.github_busy {
            return;
        }
        self.github_busy = true;
        self.github_error = None;
        self.github_installed = None;
        self.call(
            Request::GithubInstall,
            "plugin.github_install",
            json!({"url": url}),
        );
    }

    pub fn github_check(&mut self) {
        if self.github_busy || !self.ui_privileged || self.github_installed.is_some() {
            return;
        }
        self.github_busy = true;
        self.github_error = None;
        self.call(Request::GithubCheck, "plugin.github_check", json!({}));
    }

    pub fn github_update(&mut self, id: &str) {
        if self.github_busy {
            return;
        }
        self.github_busy = true;
        self.github_error = None;
        self.call(
            Request::GithubUpdate,
            "plugin.github_update",
            json!({"plugin_id": id}),
        );
    }

    pub fn github_activate(&mut self, id: &str) {
        if self.github_busy {
            return;
        }
        self.github_busy = true;
        self.github_error = None;
        self.call(
            Request::GithubEnable,
            "plugin.enable",
            json!({"plugin_id": id}),
        );
    }

    pub fn delete_plugin(&mut self, plugin_id: &str) {
        self.call(
            Request::Plugins,
            "plugin.delete",
            json!({"plugin_id": plugin_id}),
        );
        self.call(Request::PluginBlocks, "plugin.blocks", json!({}));
    }

    fn apply_orchestrators(&mut self, list: Vec<OrchestratorSpec>) {
        let selected = self.thread_orchestrators.len();
        self.thread_orchestrators
            .retain(|_, oid| list.iter().any(|o| o.id == *oid && o.error.is_none()));
        if self.thread_orchestrators.len() != selected {
            self.mark_prefs_dirty();
        }
        if self
            .preferred_orchestrator
            .as_deref()
            .is_some_and(|oid| !list.iter().any(|o| o.id == oid && o.error.is_none()))
        {
            self.preferred_orchestrator = None;
            self.mark_prefs_dirty();
        }
        self.orchestrators = list;
    }

    /// Relê a lista sem notificar os outros clientes.
    pub fn refresh_orchestrators(&mut self) {
        self.call(Request::Orchestrators, "orchestrator.list", json!({}));
    }

    pub fn reload_orchestrators(&mut self) {
        self.call(Request::Orchestrators, "orchestrator.reload", json!({}));
    }

    pub fn delete_orchestrator(&mut self, id: &str) {
        self.thread_orchestrators.retain(|_, oid| oid != id);
        if self.preferred_orchestrator.as_deref() == Some(id) {
            self.preferred_orchestrator = None;
        }
        self.mark_prefs_dirty();
        self.call(
            Request::Orchestrators,
            "orchestrator.delete",
            json!({"id": id}),
        );
    }

    pub fn select_orchestrator(
        &mut self,
        thread_id: &str,
        orchestrator_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.select_orchestrator_no_cx(thread_id, orchestrator_id);
        cx.notify();
    }

    fn select_orchestrator_no_cx(&mut self, thread_id: &str, orchestrator_id: &str) {
        let Some(spec) = self
            .orchestrators
            .iter()
            .find(|o| o.id == orchestrator_id && o.error.is_none())
            .cloned()
        else {
            return;
        };
        self.thread_orchestrators
            .insert(thread_id.to_owned(), spec.id.clone());
        self.preferred_orchestrator = Some(spec.id);
        self.mark_prefs_dirty();

        let planner = &spec.planner;
        let same_provider = self
            .threads
            .iter()
            .any(|t| t.id == thread_id && t.provider_id == planner.provider);
        let initial_model = planner.model.as_deref().map(|m| ("model", m));
        if !same_provider {
            if let Some(thread) = self.threads.iter_mut().find(|t| t.id == thread_id) {
                thread.provider_id = planner.provider.clone();
            }
            self.switching_provider
                .insert(thread_id.to_owned(), planner.provider.clone());
            let mut cached = self
                .model_cache
                .get(&planner.provider)
                .cloned()
                .unwrap_or_default();
            if let Some((cid, val)) = initial_model
                && let Some(opt) = cached.iter_mut().find(|o| o.id == cid)
            {
                opt.current = val.to_owned();
            }
            if let Some(chat) = self.chats.get_mut(thread_id) {
                chat.config_options = cached;
            }
            let mut params = json!({"thread_id": thread_id, "provider_id": planner.provider});
            if let Some((cid, val)) = initial_model {
                params["config_id"] = json!(cid);
                params["value"] = json!(val);
            }
            self.call(
                Request::SetProvider(thread_id.to_owned()),
                "acp.set_provider",
                params,
            );
        } else if let Some(model) = planner.model.as_deref() {
            let model_opt_id = self
                .chats
                .get(thread_id)
                .and_then(|c| c.config_options.iter().find(|o| o.category == "model"))
                .map(|o| o.id.clone())
                .unwrap_or_else(|| "model".into());
            if let Some(chat) = self.chats.get_mut(thread_id)
                && let Some(opt) = chat
                    .config_options
                    .iter_mut()
                    .find(|o| o.id == model_opt_id)
            {
                opt.current = model.to_owned();
            }
            self.call(
                Request::Other,
                "acp.set_config",
                json!({"thread_id": thread_id, "config_id": model_opt_id, "value": model}),
            );
        }
        if let Some(effort) = planner.effort.as_deref() {
            let effort_opt_id = self
                .chats
                .get(thread_id)
                .and_then(|c| {
                    c.config_options
                        .iter()
                        .find(|o| o.category == "thought_level" || o.category == "effort")
                })
                .map(|o| o.id.clone())
                .or_else(|| {
                    self.model_cache.get(&planner.provider).and_then(|opts| {
                        opts.iter()
                            .find(|o| o.category == "thought_level" || o.category == "effort")
                            .map(|o| o.id.clone())
                    })
                })
                .unwrap_or_else(|| "thought_level".into());
            if let Some(chat) = self.chats.get_mut(thread_id)
                && let Some(opt) = chat
                    .config_options
                    .iter_mut()
                    .find(|o| o.id == effort_opt_id)
            {
                opt.current = effort.to_owned();
            }
            self.call(
                Request::Other,
                "acp.set_config",
                json!({"thread_id": thread_id, "config_id": effort_opt_id, "value": effort}),
            );
        }
    }

    pub fn clear_orchestrator(&mut self, thread_id: &str) {
        if self.thread_orchestrators.remove(thread_id).is_some() {
            self.preferred_orchestrator = None;
            self.mark_prefs_dirty();
        }
    }

    pub fn select_tab(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(tab) = self.all_tabs().into_iter().find(|t| t.id == id) {
            self.focus_tab(tab, cx);
        }
    }

    /// Foca um terminal em aba, sem confundi-lo com uma conversa homônima.
    pub(crate) fn select_terminal_tab(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        if self.login_terminal.as_deref() == Some(id) || self.is_sidebar_terminal(id) {
            return false;
        }
        let Some(tab) = self
            .all_tabs()
            .into_iter()
            .find(|t| t.id == id && !t.chat && !t.plugin)
        else {
            return false;
        };
        self.focus_tab(tab, cx);
        true
    }

    fn focus_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        let Tab {
            id, workspace_id, ..
        } = tab;
        let prev_ws = self.focused_workspace();
        self.workspace = workspace_id;
        self.preferred_active = None;
        let current = self.visible();
        if current.iter().any(|v| v == &id) {
            // Já visível em um painel: apenas foca esse painel.
            self.focused = Some(id);
        } else {
            // Troca a aba do painel atualmente focado pela aba clicada.
            let mut slots = current;
            replace_focused_slot(&mut slots, self.focused.as_deref(), &id);
            self.pane_slots = slots;
            self.active = Some(id.clone());
            self.focused = Some(id);
        }
        self.sync_visible();
        self.mark_prefs_dirty();
        if self.focused_workspace() != prev_ws {
            self.reset_review_for_workspace();
        }
        cx.notify();
    }

    pub fn refresh_usage(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.connected {
            self.usage_loading = true;
            self.call(Request::Usage, "acp.usage", json!({"force": force}));
            cx.notify();
        }
    }

    pub fn add_account(&mut self, base: &str, name: &str) {
        let params = json!({"base": base, "name": name});
        self.call(Request::AccountAdded, "acp.account_add", params);
    }

    pub fn close_login_terminal(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.login_terminal.take() {
            self.screens.remove(&id);
            self.sizes.remove(&id);
            self.call(Request::Other, "terminal.kill", json!({"id": id}));
            self.call(Request::Providers, "acp.providers", json!({}));
            self.call(Request::Usage, "acp.usage", json!({"force": true}));
            cx.notify();
        }
    }

    pub(crate) fn load_reserve(&mut self) {
        if self.connected {
            self.call(Request::Reserve, "acp.reserve_get", json!({}));
        }
    }

    /// `None` grava "Nenhum". O daemon só aceita pelo canal privado desta janela.
    pub fn set_reserve(&mut self, provider: Option<&str>, model: Option<&str>) {
        if self.connected && self.ui_privileged {
            self.call(
                Request::Reserve,
                "acp.reserve_set",
                json!({"provider": provider, "model": model}),
            );
        }
    }

    pub fn remove_account(&mut self, id: &str, cx: &mut Context<Self>) {
        // Remoção otimista imediata na UI; limpeza do diretório ocorre em background no daemon.
        self.providers.retain(|p| p.id != id);
        self.usage.retain(|u| u.provider_id != id);
        self.call(Request::Other, "acp.account_remove", json!({"id": id}));
        self.call(Request::Providers, "acp.providers", json!({}));
        cx.notify();
    }

    pub fn new_cli_terminal(&mut self, command: Vec<String>, provider_id: Option<String>) {
        let mut params = json!({"workspace_id": self.workspace, "command": command});
        if let Some(pid) = provider_id {
            params["provider_id"] = json!(pid);
        }
        self.call(Request::Created, "terminal.create", params);
    }

    /// Abre uma nova conversa usando o provedor padrão salvo no daemon.
    pub fn new_default_thread(&mut self) {
        if self.workspace.is_none() {
            return;
        }
        let params = json!({"workspace_id": self.workspace});
        self.call(Request::ThreadCreated, "acp.thread_create", params);
    }

    pub fn delete_thread(&mut self, id: &str, cx: &mut Context<Self>) {
        let params = json!({"thread_id": id});
        self.call(Request::Other, "acp.thread_delete", params);
        self.threads.retain(|t| t.id != id);
        self.bot_threads.retain(|t| t.id != id);
        self.chats.remove(id);
        if self.thread_orchestrators.remove(id).is_some() {
            self.mark_prefs_dirty();
        }
        if self.assistant_thread_id.as_deref() == Some(id) {
            self.assistant_thread_id = None;
            self.mark_prefs_dirty();
        }
        self.sync_visible();
        cx.notify();
    }

    /// Cria uma thread ACP dedicada ao assistente global usando um workspace real existente,
    /// sem substituir a aba ativa do projeto.
    pub fn start_assistant_thread(&mut self, cx: &mut Context<Self>) {
        if self
            .assistant_thread_id
            .as_deref()
            .is_some_and(|id| self.threads.iter().any(|t| t.id == id))
            || self
                .pending
                .values()
                .any(|request| matches!(request, Request::AssistantThreadCreated))
        {
            return;
        }
        let ws = self
            .workspace
            .clone()
            .or_else(|| self.workspaces.first().map(|w| w.id.clone()));
        let Some(ws_id) = ws else {
            return;
        };
        let params = json!({"workspace_id": ws_id});
        self.call(Request::AssistantThreadCreated, "acp.thread_create", params);
        cx.notify();
    }

    pub fn create_bot(&mut self, name: &str, instructions: &str, animal: String) {
        let Some(parent) = self.assistant_thread_id.clone() else {
            return;
        };
        self.call(
            Request::BotCreated(animal),
            "acp.bot_create",
            json!({"parent_thread_id": parent, "name": name, "instructions": instructions}),
        );
    }

    pub fn new_session(&mut self, id: &str) {
        self.call(
            Request::NewSession(id.to_owned()),
            "acp.thread_new_session",
            json!({"thread_id": id}),
        );
    }

    pub fn ensure_chat_loaded(&mut self, id: &str) -> bool {
        if !self.connected || self.chats.contains_key(id) {
            return false;
        }
        self.chats.insert(id.to_owned(), Chat::default());
        self.call(
            Request::History(id.to_owned()),
            "acp.thread_history",
            json!({"thread_id": id}),
        );
        true
    }

    pub fn ensure_assistant_loaded(&mut self) -> bool {
        if let Some(tid) = self.assistant_thread_id.clone()
            && self.threads.iter().any(|t| t.id == tid)
        {
            return self.ensure_chat_loaded(&tid);
        }
        false
    }

    pub fn set_memory_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.memory_enabled != enabled {
            self.memory_enabled = enabled;
            self.mark_prefs_dirty();
            cx.notify();
        }
    }

    pub fn refresh_memories(&mut self) {
        if self.connected && self.ui_privileged {
            self.call(Request::Memories, "memory.list", json!({}));
        }
    }

    pub fn create_memory(
        &mut self,
        scope: MemoryScope,
        project_id: Option<String>,
        content: String,
        confirmed: bool,
    ) {
        if !self.connected {
            self.memory_error =
                Some(tr!("Sem conexão com o daemon.", "No connection to the daemon.").into());
            return;
        }
        let mut params = json!({
            "scope": scope.as_str(),
            "content": content,
            "confirmed": confirmed,
        });
        if let Some(pid) = project_id {
            params["project_id"] = json!(pid);
        }
        self.call(Request::MemoryMutate, "memory.create", params);
    }

    pub fn update_memory(&mut self, id: String, content: String, confirmed: bool) {
        if !self.connected {
            self.memory_error =
                Some(tr!("Sem conexão com o daemon.", "No connection to the daemon.").into());
            return;
        }
        self.call(
            Request::MemoryMutate,
            "memory.update",
            json!({
                "id": id,
                "content": content,
                "confirmed": confirmed,
            }),
        );
    }

    pub fn delete_memory(&mut self, id: String) {
        if !self.connected {
            self.memory_error =
                Some(tr!("Sem conexão com o daemon.", "No connection to the daemon.").into());
            return;
        }
        self.call(Request::MemoryMutate, "memory.delete", json!({ "id": id }));
    }

    pub fn refresh_vault(&mut self) {
        if self.connected && self.ui_privileged {
            self.call(Request::VaultStatus, "vault.status", json!({}));
            self.call(Request::VaultList, "vault.list", json!({}));
            self.call(
                Request::VaultPendingApprovals,
                "vault.pending_approvals",
                json!({}),
            );
        }
    }

    pub fn refresh_vault_audit(&mut self) {
        if self.connected && self.ui_privileged {
            self.call(Request::VaultAudit, "vault.audit", json!({ "limit": 50 }));
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_vault_entry(
        &mut self,
        name: String,
        scope: MemoryScope,
        project_id: Option<String>,
        allowed_providers: Vec<String>,
        destination: String,
        command: Vec<String>,
        field_name: String,
        mut field_value: String,
        policy: VaultPolicy,
    ) {
        if !self.connected || !self.ui_privileged {
            crate::blocks::credentials::zeroize_string(&mut field_value);
            self.vault_error = Some(
                tr!(
                    "Canal privado da UI indisponível.",
                    "UI private channel unavailable."
                )
                .into(),
            );
            return;
        }
        let mut values = serde_json::Map::new();
        values.insert(
            field_name.clone(),
            Value::String(std::mem::take(&mut field_value)),
        );
        let mut field_spec = serde_json::Map::new();
        field_spec.insert("name".into(), Value::String(field_name.clone()));
        field_spec.insert("label".into(), Value::String(field_name));
        field_spec.insert("secret".into(), Value::Bool(true));
        field_spec.insert("required".into(), Value::Bool(true));
        let mut params = serde_json::Map::new();
        params.insert("name".into(), Value::String(name));
        params.insert("scope".into(), Value::String(scope.as_str().into()));
        params.insert(
            "allowed_providers".into(),
            Value::Array(allowed_providers.into_iter().map(Value::String).collect()),
        );
        params.insert("destination".into(), Value::String(destination));
        params.insert(
            "command".into(),
            Value::Array(command.into_iter().map(Value::String).collect()),
        );
        params.insert(
            "fields".into(),
            Value::Array(vec![Value::Object(field_spec)]),
        );
        params.insert("values".into(), Value::Object(values));
        params.insert("policy".into(), Value::String(policy.as_str().into()));
        if let Some(pid) = project_id {
            params.insert("project_id".into(), Value::String(pid));
        }
        self.call(Request::VaultMutate, "vault.create", Value::Object(params));
    }

    pub fn set_vault_policy(&mut self, id: String, policy: VaultPolicy) {
        if !self.connected || !self.ui_privileged {
            self.vault_error = Some(
                tr!(
                    "Canal privado da UI indisponível.",
                    "UI private channel unavailable."
                )
                .into(),
            );
            return;
        }
        self.call(
            Request::VaultMutate,
            "vault.update_policy",
            json!({ "id": id, "policy": policy.as_str() }),
        );
    }

    pub fn revoke_vault_entry(&mut self, id: String) {
        if !self.connected || !self.ui_privileged {
            self.vault_error = Some(
                tr!(
                    "Canal privado da UI indisponível.",
                    "UI private channel unavailable."
                )
                .into(),
            );
            return;
        }
        self.call(Request::VaultMutate, "vault.revoke", json!({ "id": id }));
    }

    pub fn delete_vault_entry(&mut self, id: String) {
        if !self.connected || !self.ui_privileged {
            self.vault_error = Some(
                tr!(
                    "Canal privado da UI indisponível.",
                    "UI private channel unavailable."
                )
                .into(),
            );
            return;
        }
        self.call(Request::VaultMutate, "vault.delete", json!({ "id": id }));
    }

    pub fn has_vault_token(&self, request_id: &str) -> bool {
        self.vault_tokens.contains_key(request_id)
    }

    pub fn resolve_vault_approval(&mut self, request_id: &str, approved: bool) {
        if !self.connected || !self.ui_privileged {
            self.vault_error = Some(
                tr!(
                    "Canal privado da UI indisponível.",
                    "UI private channel unavailable."
                )
                .into(),
            );
            return;
        }
        let Some(mut token) = self.vault_tokens.remove(request_id) else {
            return;
        };
        for list in self.pending_vault_approvals.values_mut() {
            list.retain(|r| r.request_id != request_id);
        }
        self.pending_vault_approvals.retain(|_, v| !v.is_empty());
        let mut map = serde_json::Map::new();
        map.insert("request_id".into(), Value::String(request_id.to_owned()));
        map.insert(
            "auth_token".into(),
            Value::String(std::mem::take(&mut token)),
        );
        map.insert("approved".into(), Value::Bool(approved));
        self.call(
            Request::VaultMutate,
            "vault.resolve_approval",
            Value::Object(map),
        );
    }

    /// Navega para o workspace principal de um projeto adicionado.
    pub fn focus_project(&mut self, project_id: &str, cx: &mut Context<Self>) {
        let ws_id = self
            .workspaces
            .iter()
            .find(|w| w.project_id == project_id && !w.is_worktree)
            .or_else(|| self.workspaces.iter().find(|w| w.project_id == project_id))
            .map(|w| w.id.clone());
        if let Some(id) = ws_id {
            self.select_workspace(Some(id), cx);
        }
    }

    pub fn prompt(&mut self, id: &str, text: &str, attachments: &[ChatAttachment]) {
        if let Some(requested) = flux_protocol::browser_mention(text)
            && let Some(plugin) = self.official.iter().find(|p| p.id == "browser")
            && requested.or_else(|| plugin.default_engine()) == Some("chrome")
            && plugin.active("chrome")
        {
            self.open_browser_temp();
        }
        let is_assistant = self.assistant_thread_id.as_deref() == Some(id);
        let mut params = json!({
            "thread_id": id,
            "text": text,
            "include_memory": is_assistant && self.memory_enabled && self.ui_privileged,
            "memory_explicit_projects_only": is_assistant,
        });
        if is_assistant && self.ui_privileged {
            params["global_assistant"] = json!(true);
        }
        if !attachments.is_empty() {
            params["attachments"] = json!(attachments);
        }
        if let Some(oid) = self.thread_orchestrators.get(id) {
            params["orchestrator_id"] = json!(oid);
        }
        self.call(Request::Other, "acp.prompt", params);
    }

    pub fn cancel(&mut self, id: &str) {
        self.call(Request::Other, "acp.cancel", json!({"thread_id": id}));
    }

    pub fn set_mode(&mut self, id: &str, mode: &str, cx: &mut Context<Self>) {
        if let Some(thread) = self.threads.iter_mut().find(|t| t.id == id) {
            thread.mode = mode.to_owned();
        }
        let params = json!({"thread_id": id, "mode": mode});
        self.call(Request::Other, "acp.set_mode", params);
        cx.notify();
    }

    pub fn set_provider(
        &mut self,
        id: &str,
        provider_id: &str,
        initial_config: Option<(&str, &str)>,
        cx: &mut Context<Self>,
    ) {
        let same = self
            .threads
            .iter()
            .any(|t| t.id == id && t.provider_id == provider_id);
        if same {
            if let Some((cid, val)) = initial_config {
                self.set_config(id, cid, val, cx);
            }
            return;
        }
        if let Some(thread) = self.threads.iter_mut().find(|t| t.id == id) {
            thread.provider_id = provider_id.to_owned();
        }
        self.switching_provider
            .insert(id.to_owned(), provider_id.to_owned());
        let mut cached = self
            .model_cache
            .get(provider_id)
            .cloned()
            .unwrap_or_default();
        if let Some((cid, val)) = initial_config
            && let Some(opt) = cached.iter_mut().find(|o| o.id == cid)
        {
            opt.current = val.to_owned();
        }
        if let Some(chat) = self.chats.get_mut(id) {
            chat.config_options = cached;
        }
        let mut params = json!({"thread_id": id, "provider_id": provider_id});
        if let Some((cid, val)) = initial_config {
            params["config_id"] = json!(cid);
            params["value"] = json!(val);
        }
        self.call(
            Request::SetProvider(id.to_owned()),
            "acp.set_provider",
            params,
        );
        cx.notify();
    }

    pub fn set_config(&mut self, id: &str, config_id: &str, value: &str, cx: &mut Context<Self>) {
        if let Some(chat) = self.chats.get_mut(id)
            && let Some(opt) = chat.config_options.iter_mut().find(|o| o.id == config_id)
        {
            opt.current = value.to_owned();
        }
        let params = json!({"thread_id": id, "config_id": config_id, "value": value});
        self.call(Request::Other, "acp.set_config", params);
        cx.notify();
    }

    pub fn resolve(&mut self, id: &str, request_id: u64, decision: &str) {
        let params = json!({"thread_id": id, "request_id": request_id, "decision": decision});
        self.call(Request::Other, "acp.resolve_permission", params);
    }

    fn thread_workspace(&self, id: &str) -> Option<String> {
        self.thread_of(id).map(|t| t.workspace_id)
    }

    /// Conversa listada ou de subagente já carregada.
    pub fn thread_of(&self, id: &str) -> Option<Thread> {
        self.threads
            .iter()
            .find(|t| t.id == id)
            .or_else(|| self.side_threads.get(id))
            .cloned()
    }

    /// Carrega a conversa de um subagente sem abri-la como aba.
    pub fn load_side_chat(&mut self, id: &str) {
        if self.chats.contains_key(id) && self.thread_of(id).is_some() {
            return;
        }
        self.chats.entry(id.to_owned()).or_default();
        self.call(
            Request::History(id.to_owned()),
            "acp.thread_history",
            json!({ "thread_id": id }),
        );
    }

    /// Mostra ou esconde o que um turno mudou.
    pub fn toggle_diff(&mut self, id: &str, turn: u32, after: u32, cx: &mut Context<Self>) {
        let Some(chat) = self.chats.get_mut(id) else {
            return;
        };
        if chat.has_diff(turn) {
            chat.set_diff(turn, None);
            return cx.notify();
        }
        if let Some(workspace) = self.thread_workspace(id) {
            let params = json!({"workspace_id": workspace, "thread_id": id, "turn": after});
            self.call(Request::Diff(id.to_owned(), turn), "workspace.diff", params);
        }
    }

    /// Volta a conversa para antes de uma mensagem, com os arquivos junto.
    pub fn rewind(&mut self, id: &str, turn: u32) {
        let params = json!({"thread_id": id, "turn": turn});
        self.call(Request::Rewound(id.to_owned()), "acp.thread_rewind", params);
    }

    /// Devolve os arquivos ao checkpoint anterior a um turno.
    pub fn revert(&mut self, id: &str, before: u32) {
        if let Some(workspace) = self.thread_workspace(id) {
            let params = json!({"workspace_id": workspace, "thread_id": id, "turn": before});
            self.call(Request::Reverted, "workspace.rollback", params);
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

    pub fn swap_pane_slots(&mut self, a: usize, b: usize, cx: &mut Context<Self>) {
        let mut slots = self.visible();
        if swap_slots(&mut slots, a, b) {
            self.pane_slots = slots;
            self.mark_prefs_dirty();
            cx.notify();
        }
    }

    pub fn assign_tab_to_pane(&mut self, tab_id: &str, pane_idx: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.all_tabs().into_iter().find(|t| t.id == tab_id) else {
            return;
        };
        let mut slots = self.visible();
        if !assign_slot(&mut slots, tab_id, pane_idx) {
            return;
        }
        let prev_ws = self.focused_workspace();
        self.pane_slots = slots;
        self.active = Some(tab_id.to_owned());
        self.focused = Some(tab_id.to_owned());
        self.workspace = tab.workspace_id;
        self.preferred_active = None;
        self.sync_visible();
        self.mark_prefs_dirty();
        if self.focused_workspace() != prev_ws {
            self.reset_review_for_workspace();
        }
        cx.notify();
    }

    pub fn close_pane_slot(&mut self, pane_idx: usize, cx: &mut Context<Self>) {
        if self.pane_count <= 1 {
            return;
        }
        let mut slots = self.visible();
        let prev_ws = self.focused_workspace();
        let (next_count, next_focus) = remove_slot(
            &mut slots,
            self.pane_count,
            self.focused.as_deref(),
            pane_idx,
        );
        self.pane_count = next_count;
        self.pane_slots = slots;
        self.focused = next_focus;
        if let Some(foc_id) = self.focused.clone() {
            self.active = Some(foc_id.clone());
            if let Some(tab) = self.all_tabs().into_iter().find(|t| t.id == foc_id) {
                self.workspace = tab.workspace_id;
            }
        }
        self.sync_visible();
        self.mark_prefs_dirty();
        if self.focused_workspace() != prev_ws {
            self.reset_review_for_workspace();
        }
        cx.notify();
    }

    pub fn toggle_split(&mut self, cx: &mut Context<Self>) {
        let next = match self.pane_count {
            1 => 2,
            2 => 3,
            3 => 4,
            _ => 1,
        };
        let have = self.all_tabs().len();
        // Se só existe 1 aba ao abrir o 2º painel, cria um terminal; se já está no máximo
        // de abas disponíveis (ex.: 2 abas e clicou no 3º), volta para 1 painel.
        if next == 2 && have < 2 {
            self.pane_count = 2;
            self.new_terminal();
        } else if next > 1 && have < next as usize {
            self.pane_count = 1;
        } else {
            self.pane_count = next;
        }
        self.sync_visible();
        self.mark_prefs_dirty();
        cx.notify();
    }

    pub fn add_project(&mut self, path: PathBuf) {
        self.call(Request::AddProject, "project.add", json!({"path": path}));
    }

    pub fn cancel_subagent(&mut self, task_id: &str, cx: &mut Context<Self>) {
        self.call(
            Request::Other,
            "acp.task_cancel",
            json!({ "task_id": task_id }),
        );
        cx.notify();
    }

    /// Pede a conversa do subagente ao daemon; a aba abre quando a resposta chega.
    pub fn open_subagent(&mut self, task_id: &str) {
        self.call(
            Request::SubagentOpened,
            "acp.subagent_open",
            json!({ "task_id": task_id }),
        );
    }

    /// Subagentes da conversa que ainda aparecem no card.
    pub fn visible_subagents(&self, thread_id: &str) -> Vec<SubagentInfo> {
        self.subagents
            .get(thread_id)
            .into_iter()
            .flatten()
            .cloned()
            .collect()
    }

    fn upsert_subagent(&mut self, info: SubagentInfo) {
        let list = self
            .subagents
            .entry(info.parent_thread_id.clone())
            .or_default();
        if let Some(existing) = list.iter_mut().find(|s| s.task_id == info.task_id) {
            *existing = info;
        } else {
            list.push(info);
        }
        list.sort_by(|a, b| {
            a.started_at
                .cmp(&b.started_at)
                .then_with(|| a.task_id.cmp(&b.task_id))
        });
    }

    pub fn answer_question(
        &mut self,
        thread_id: &str,
        resp: QuestionResponse,
        cx: &mut Context<Self>,
    ) {
        if self
            .pending_questions
            .get(thread_id)
            .is_some_and(|r| r.request_id == resp.request_id)
        {
            self.pending_questions.remove(thread_id);
        }
        let log = self
            .answered_questions
            .entry(thread_id.to_owned())
            .or_default();
        if !log.iter().any(|r| r.request_id == resp.request_id) {
            self.answered_question_times
                .entry(resp.request_id.clone())
                .or_insert_with(Instant::now);
            log.push(resp.clone());
        }
        self.schedule_answered_tick(cx);
        if let Ok(params) = serde_json::to_value(&resp) {
            self.call(Request::Other, "acp.answer_question", params);
        }
        cx.notify();
    }

    fn schedule_answered_tick(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            for _ in 0..6 {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let keep = this
                    .update(cx, |s, cx| {
                        let now = Instant::now();
                        s.answered_question_times.retain(|_, at| {
                            now.saturating_duration_since(*at).as_secs()
                                < crate::blocks::question::ANSWERED_DISMISS_SECS
                        });
                        cx.notify();
                        !s.answered_question_times.is_empty()
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn has_credential_token(&self, request_id: &str) -> bool {
        self.ui_privileged && self.credential_tokens.contains_key(request_id)
    }

    pub fn submit_credential(
        &mut self,
        thread_id: &str,
        request_id: &str,
        mut values: HashMap<String, String>,
        cx: &mut Context<Self>,
    ) {
        if !self.ui_privileged || !self.credential_tokens.contains_key(request_id) {
            crate::blocks::credentials::zeroize_map(&mut values);
            return;
        }
        if let Some(list) = self.pending_credentials.get_mut(thread_id)
            && let Some(req) = list.iter_mut().find(|r| r.request_id == request_id)
        {
            req.status = CredentialStatus::Running;
        }
        let mut token = self
            .credential_tokens
            .remove(request_id)
            .unwrap_or_default();
        let mut val_map = serde_json::Map::with_capacity(values.len());
        for (k, mut v) in values.drain() {
            val_map.insert(k, Value::String(std::mem::take(&mut v)));
        }
        let mut payload = serde_json::Map::with_capacity(3);
        payload.insert("request_id".into(), Value::String(request_id.to_owned()));
        payload.insert(
            "auth_token".into(),
            Value::String(std::mem::take(&mut token)),
        );
        payload.insert("values".into(), Value::Object(val_map));
        self.call(
            Request::Other,
            "acp.submit_credentials",
            Value::Object(payload),
        );
        cx.notify();
    }

    pub fn cancel_credential(&mut self, thread_id: &str, request_id: &str, cx: &mut Context<Self>) {
        let is_running = self
            .pending_credentials
            .get(thread_id)
            .and_then(|list| list.iter().find(|r| r.request_id == request_id))
            .is_some_and(|r| r.status == CredentialStatus::Running);
        if !is_running
            && let Some(list) = self.pending_credentials.get_mut(thread_id)
            && let Some(pos) = list.iter().position(|r| r.request_id == request_id)
        {
            let req = list.remove(pos);
            if list.is_empty() {
                self.pending_credentials.remove(thread_id);
            }
            let resp = CredentialResponse {
                request_id: request_id.to_owned(),
                thread_id: thread_id.to_owned(),
                status: CredentialStatus::Cancelled,
            };
            let log = self
                .resolved_credentials
                .entry(thread_id.to_owned())
                .or_default();
            if !log.iter().any(|(_, _, r)| r.request_id == resp.request_id) {
                log.push((req.purpose, req.destination, resp));
            }
        }
        self.call(
            Request::Other,
            "acp.cancel_credentials",
            json!({ "request_id": request_id }),
        );
        cx.notify();
    }

    pub fn approve_worktree(
        &mut self,
        thread_id: &str,
        request_id: &str,
        approved: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.ui_privileged {
            return;
        }
        if let Some(list) = self.pending_worktrees.get_mut(thread_id) {
            list.retain(|r| r.request_id != request_id);
            if list.is_empty() {
                self.pending_worktrees.remove(thread_id);
            }
        }
        self.call(
            Request::Other,
            "acp.approve_worktree",
            json!({ "request_id": request_id, "approved": approved }),
        );
        cx.notify();
    }

    pub fn dequeue_prompt(&mut self, thread_id: &str, queue_id: &str, cx: &mut Context<Self>) {
        if let Some(items) = self.queued_prompts.get_mut(thread_id) {
            items.retain(|i| i.id != queue_id);
            if items.is_empty() {
                self.queued_prompts.remove(thread_id);
            }
        }
        self.call(
            Request::Other,
            "acp.dequeue_prompt",
            json!({ "thread_id": thread_id, "queue_id": queue_id }),
        );
        cx.notify();
    }

    fn upsert_followup(&mut self, task: FollowupTask) {
        let list = self
            .followups
            .entry(task.parent_thread_id.clone())
            .or_default();
        if let Some(existing) = list.iter_mut().find(|t| t.id == task.id) {
            *existing = task;
        } else {
            list.push(task);
        }
    }

    pub fn open_followup_history(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        if !self.chats.contains_key(thread_id) {
            self.chats.insert(thread_id.to_owned(), Chat::default());
            self.call(
                Request::History(thread_id.to_owned()),
                "acp.thread_history",
                json!({ "thread_id": thread_id }),
            );
        }
        self.select_tab(thread_id, cx);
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

    /// Clique: começa (`clicks`) ou, com Shift, estende a seleção.
    pub fn start_selection(&mut self, id: &str, at: CellAt, clicks: Option<usize>) {
        self.selecting = Some(Selecting {
            id: id.to_owned(),
            at,
        });
        self.send_selection(id, at, clicks);
    }

    pub fn drag_selection(&mut self, id: &str, at: CellAt, cx: &mut Context<Self>) {
        match &mut self.selecting {
            Some(drag) if drag.id == id && drag.at != at => drag.at = at,
            _ => return,
        }
        self.send_selection(id, at, None);
        if !self.outside(id, at.1) {
            self.autoscroll = None;
        } else if self.autoscroll.is_none() {
            // Parado fora do terminal, o histórico continua rolando.
            self.autoscroll = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                    let step = this.update(cx, |store, _| {
                        if let Some(drag) = &store.selecting {
                            let (id, at) = (drag.id.clone(), drag.at);
                            store.send_selection(&id, at, None);
                        }
                    });
                    if step.is_err() {
                        break;
                    }
                }
            }));
        }
    }

    pub fn end_selection(&mut self, id: &str) {
        if self.selecting.as_ref().is_some_and(|drag| drag.id == id) {
            self.selecting = None;
            self.autoscroll = None;
            self.copy_selection(id);
        }
    }

    pub fn copy_selection(&mut self, id: &str) {
        self.call(Request::Selection, "terminal.selection", json!({"id": id}));
    }

    fn outside(&self, id: &str, row: i32) -> bool {
        let rows = self.screens.get(id).map_or(0, |screen| screen.lines.len());
        row < 0 || row >= rows as i32
    }

    fn send_selection(&mut self, id: &str, (col, row, right): CellAt, clicks: Option<usize>) {
        let clicks = clicks.map(|n| n.min(3));
        let params = json!({"id": id, "col": col, "row": row, "right": right, "clicks": clicks});
        self.call(Request::Other, "terminal.select", params);
    }

    pub fn scroll(&mut self, id: &str, lines: i32) {
        let params = json!({"id": id, "lines": lines});
        self.call(Request::Other, "terminal.scroll", params);
    }

    /// Chamado pelo desenho: só envia (e grava em `sizes`) quando conectado, anexado e o tamanho muda.
    pub fn resize(&mut self, id: &str, cols: u16, rows: u16) {
        if !self.connected || !self.screens.contains_key(id) {
            return;
        }
        if self.sizes.get(id) != Some(&(cols, rows)) {
            self.sizes.insert(id.to_owned(), (cols, rows));
            let params = json!({"id": id, "cols": cols, "rows": rows});
            self.call(Request::Other, "terminal.resize", params);
        }
    }
}

fn resolve_visible_panes(
    all_tabs: &[Tab],
    ws_tabs: &[Tab],
    pane_slots: &[String],
    active: Option<&str>,
    target: usize,
) -> Vec<String> {
    let mut visible = Vec::with_capacity(target);
    let slot_pool = if target > 1 { all_tabs } else { ws_tabs };
    for id in pane_slots {
        if visible.len() >= target {
            break;
        }
        if slot_pool.iter().any(|t| t.id == *id) && !visible.contains(id) {
            visible.push(id.clone());
        }
    }
    if visible.is_empty()
        && let Some(act) = active
        && ws_tabs.iter().any(|t| t.id == act)
    {
        visible.push(act.to_owned());
    }
    for tab in ws_tabs {
        if visible.len() >= target {
            break;
        }
        if !visible.contains(&tab.id) {
            visible.push(tab.id.clone());
        }
    }
    visible
}

fn replace_focused_slot(slots: &mut Vec<String>, focused: Option<&str>, new_id: &str) {
    if let Some(foc) = focused
        && let Some(slot) = slots.iter_mut().find(|s| s.as_str() == foc)
    {
        *slot = new_id.to_owned();
    } else if let Some(first) = slots.first_mut() {
        *first = new_id.to_owned();
    } else {
        slots.push(new_id.to_owned());
    }
}

fn swap_slots(slots: &mut [String], a: usize, b: usize) -> bool {
    if a == b || a >= slots.len() || b >= slots.len() {
        return false;
    }
    slots.swap(a, b);
    true
}

fn assign_slot(slots: &mut [String], tab_id: &str, pane_idx: usize) -> bool {
    if pane_idx >= slots.len() {
        return false;
    }
    if let Some(other) = slots.iter().position(|s| s == tab_id) {
        if other != pane_idx {
            slots.swap(other, pane_idx);
        }
    } else {
        slots[pane_idx] = tab_id.to_owned();
    }
    true
}

fn remove_slot(
    slots: &mut Vec<String>,
    pane_count: u8,
    focused: Option<&str>,
    pane_idx: usize,
) -> (u8, Option<String>) {
    if pane_idx < slots.len() {
        slots.remove(pane_idx);
    }
    let next_count = pane_count.saturating_sub(1).max(1);
    slots.truncate(next_count as usize);
    let next_focus = match focused {
        Some(f) if slots.iter().any(|s| s == f) => Some(f.to_owned()),
        _ if !slots.is_empty() => {
            let idx = pane_idx.min(slots.len() - 1);
            slots.get(idx).cloned()
        }
        _ => None,
    };
    (next_count, next_focus)
}

pub fn active_keybindings_from(plugins: &[PluginInfo]) -> Vec<(String, PluginKeybindingSpec)> {
    let mut out = Vec::new();
    for p in plugins {
        if p.state == PluginState::Disabled {
            continue;
        }
        for kb in &p.keybindings {
            if !p.keybinding_conflicts.iter().any(|c| c.keys == kb.keys) {
                out.push((p.id.clone(), kb.clone()));
            }
        }
    }
    out
}

/// Formata uma combinação normalizada (`"ctrl+alt+p"`) para exibição (`"Ctrl+Alt+P"`).
pub fn format_shortcut_label(keys: &str) -> String {
    keys.split('+')
        .map(|part| match part {
            "ctrl" => "Ctrl".to_owned(),
            "alt" => "Alt".to_owned(),
            "shift" => "Shift".to_owned(),
            other => {
                let mut chars = other.chars();
                match chars.next() {
                    Some(first) => {
                        let mut s = first.to_uppercase().to_string();
                        s.push_str(chars.as_str());
                        s
                    }
                    None => String::new(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn browser_prompt_respects_manual_close_and_explicit_engine(cx: &mut gpui::TestAppContext) {
        use gpui_kit::AppContext;
        cx.new(Store::new).update(cx, |s, _| {
            s.official = vec![OfficialPlugin {
                id: "browser".into(),
                enabled: true,
                engine: "obscura".into(),
                enabled_engines: vec!["chrome".into(), "obscura".into()],
                ..Default::default()
            }];
            s.prompt("t", "@flux-browser", &[]);
            assert!(!s.browser.open);
            s.prompt("t", "@flux-browser chromium", &[]);
            assert!(s.browser.open);
            s.close_browser();
            s.on_browser_action("click");
            s.prompt("t", "@flux-browser obscura", &[]);
            assert!(!s.browser.open);
            s.official[0].enabled_engines.pop();
            s.prompt("t", "@flux-browser", &[]);
            assert!(s.browser.open);
        });
    }

    #[gpui::test]
    fn browser_agent_opens_only_the_enabled_live_engine(cx: &mut gpui::TestAppContext) {
        use gpui_kit::AppContext;
        let store = cx.new(Store::new);
        store.update(cx, |s, _| {
            for (engine, enabled, live) in [
                ("obscura", true, false),
                ("chrome", false, false),
                ("chrome", true, true),
            ] {
                s.official = vec![OfficialPlugin {
                    id: "browser".into(),
                    installed: true,
                    engine: engine.into(),
                    enabled,
                    ..Default::default()
                }];
                s.on_message(json!({"method":"plugin.event","params":{
                    "kind":"browser","data":{"action":"open"}
                }}));
                assert_eq!(s.browser.open, live);
                assert_eq!(s.browser.loading, live);
            }
            s.on_message(json!({"method":"browser.closed"}));
            assert!(!s.browser.loading);
            s.close_browser();
            assert!(!s.browser.open);
        });
    }

    #[test]
    fn multi_pane_replaces_focused_slot_and_caps_at_four() {
        let tabs: Vec<Tab> = (1..=6)
            .map(|i| Tab {
                id: format!("t{i}"),
                title: format!("Tab {i}"),
                state: AgentState::Idle,
                workspace_id: Some(if i <= 3 { "ws-a" } else { "ws-b" }.into()),
                chat: true,
                plugin: false,
            })
            .collect();
        let ws_a: Vec<Tab> = (1..=3)
            .map(|i| Tab {
                id: format!("t{i}"),
                title: format!("Tab {i}"),
                state: AgentState::Idle,
                workspace_id: Some("ws-a".into()),
                chat: true,
                plugin: false,
            })
            .collect();
        let explicit: Vec<String> = ["t1", "t2", "t3", "t4"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let mut slots = resolve_visible_panes(&tabs, &ws_a, &explicit, Some("t1"), 4);
        // Aceita painéis de projetos diferentes simultaneamente quando já estão nos slots (3 de ws-a + 1 de ws-b).
        assert_eq!(slots, vec!["t1", "t2", "t3", "t4"]);

        // Focado no 3º painel ("t3") e clica na aba "t6" (de ws-b): só o 3º painel troca.
        replace_focused_slot(&mut slots, Some("t3"), "t6");
        assert_eq!(slots, vec!["t1", "t2", "t6", "t4"]);

        // Reduzir para 2 painéis mantém os 2 primeiros slots.
        let two = resolve_visible_panes(&tabs, &ws_a, &slots, Some("t6"), 2);
        assert_eq!(two, vec!["t1", "t2"]);
    }

    #[test]
    fn switching_to_empty_workspace_does_not_leak_other_project_tabs() {
        let tab_a = Tab {
            id: "tab-a".into(),
            title: "Conversa A".into(),
            state: AgentState::Idle,
            workspace_id: Some("ws-a".into()),
            chat: true,
            plugin: false,
        };
        let tab_c = Tab {
            id: "tab-c".into(),
            title: "Conversa C".into(),
            state: AgentState::Idle,
            workspace_id: Some("ws-c".into()),
            chat: true,
            plugin: false,
        };
        let all_tabs = vec![tab_a, tab_c];
        let ws_b_tabs: Vec<Tab> = Vec::new();
        let pane_slots = vec!["tab-a".to_owned()];

        // 1 painel no workspace vazio não pode vazar aba de outro projeto.
        let single = resolve_visible_panes(&all_tabs, &ws_b_tabs, &pane_slots, None, 1);
        assert!(single.is_empty(), "esperado vazio, veio: {single:?}");

        // Split (target = 2) preserva tab-a colocada explicitamente no slot,
        // mas não puxa tab-c aleatória de all_tabs.
        let split = resolve_visible_panes(&all_tabs, &ws_b_tabs, &pane_slots, None, 2);
        assert_eq!(split, vec!["tab-a"]);
    }

    #[test]
    fn swap_pane_slots_exchanges_positions() {
        let mut slots = vec!["t1".into(), "t2".into(), "t3".into()];
        assert!(swap_slots(&mut slots, 0, 2));
        assert_eq!(slots, vec!["t3", "t2", "t1"]);
        // Índices iguais ou fora do limite não alteram.
        assert!(!swap_slots(&mut slots, 1, 1));
        assert!(!swap_slots(&mut slots, 0, 5));
        assert_eq!(slots, vec!["t3", "t2", "t1"]);
    }

    #[test]
    fn assign_tab_to_pane_handles_new_and_visible_tabs() {
        let mut slots = vec!["t1".into(), "t2".into(), "t3".into()];
        // Aba nova substitui o slot alvo.
        assert!(assign_slot(&mut slots, "t4", 1));
        assert_eq!(slots, vec!["t1", "t4", "t3"]);
        // Aba já visível troca de posição com o slot alvo.
        assert!(assign_slot(&mut slots, "t3", 0));
        assert_eq!(slots, vec!["t3", "t4", "t1"]);
        // Índice fora do limite falha sem alterar.
        assert!(!assign_slot(&mut slots, "t5", 9));
        assert_eq!(slots, vec!["t3", "t4", "t1"]);
    }

    #[test]
    fn close_pane_slot_decrements_and_adjusts_focus() {
        let mut slots = vec!["t1".into(), "t2".into(), "t3".into()];
        // Fecha o painel focado ("t2" no índice 1): reduz para 2 e foca o vizinho ("t3").
        let (count, focus) = remove_slot(&mut slots, 3, Some("t2"), 1);
        assert_eq!(count, 2);
        assert_eq!(slots, vec!["t1", "t3"]);
        assert_eq!(focus.as_deref(), Some("t3"));

        // Fecha um painel não focado ("t1" no índice 0): mantém foco em "t3".
        let (count, focus) = remove_slot(&mut slots, count, focus.as_deref(), 0);
        assert_eq!(count, 1);
        assert_eq!(slots, vec!["t3"]);
        assert_eq!(focus.as_deref(), Some("t3"));
    }

    #[test]
    fn format_shortcut_label_capitalizes_parts() {
        assert_eq!(format_shortcut_label("ctrl+alt+p"), "Ctrl+Alt+P");
        assert_eq!(format_shortcut_label("ctrl+shift+g"), "Ctrl+Shift+G");
        assert_eq!(format_shortcut_label("alt+1"), "Alt+1");
        assert_eq!(format_shortcut_label("ctrl+\\"), "Ctrl+\\");
    }

    #[test]
    fn active_keybindings_excludes_disabled_and_conflicted() {
        use flux_protocol::KeybindingConflict;
        let plugins = vec![
            PluginInfo {
                id: "p1".into(),
                name: "P1".into(),
                version: "0.1.0".into(),
                description: String::new(),
                dir: String::new(),
                state: PluginState::Running,
                error: None,
                removable: false,
                commands: Vec::new(),
                blocks: Vec::new(),
                themes: Vec::new(),
                slots: Vec::new(),
                events: Vec::new(),
                keybindings: vec![
                    PluginKeybindingSpec {
                        keys: "ctrl+k".into(),
                        command: Some("c1".into()),
                        block: None,
                    },
                    PluginKeybindingSpec {
                        keys: "ctrl+alt+p".into(),
                        command: Some("c2".into()),
                        block: None,
                    },
                ],
                keybinding_conflicts: vec![KeybindingConflict {
                    keys: "ctrl+k".into(),
                    reason: "reservado pelo Flux".into(),
                }],
                status_items: Vec::new(),
            },
            PluginInfo {
                id: "p2".into(),
                name: "P2".into(),
                version: "0.1.0".into(),
                description: String::new(),
                dir: String::new(),
                state: PluginState::Disabled,
                error: None,
                removable: false,
                commands: Vec::new(),
                blocks: Vec::new(),
                themes: Vec::new(),
                slots: Vec::new(),
                events: Vec::new(),
                keybindings: vec![PluginKeybindingSpec {
                    keys: "ctrl+alt+x".into(),
                    command: Some("c3".into()),
                    block: None,
                }],
                keybinding_conflicts: Vec::new(),
                status_items: Vec::new(),
            },
        ];
        let active = active_keybindings_from(&plugins);
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].0, "p1");
        assert_eq!(active[0].1.keys, "ctrl+alt+p");
    }

    #[gpui_kit::test]
    fn editor_handles_offline_unpriv_disconnect_stale_reads_deser_and_close_save(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::AppContext;
        let store = cx.new(Store::new);

        // 1) Offline e não autenticado recusam salvar sem travar `saving`.
        store.update(cx, |s, _| {
            s.projects = vec![Project {
                id: "p1".into(),
                name: "p1".into(),
                root_path: "/tmp/p1".into(),
            }];
            s.workspaces = vec![Workspace {
                id: "ws1".into(),
                project_id: "p1".into(),
                name: "main".into(),
                branch: Some("main".into()),
                path: "/tmp/p1".into(),
                is_worktree: false,
            }];
            s.workspace = Some("ws1".into());
            s.selected_files.insert("ws1".into(), "a.txt".into());
            s.ws_file_ws = Some("ws1".into());
            s.ws_file = Some(Arc::new(FileContent {
                path: "a.txt".into(),
                content: "v1\n".into(),
                truncated: false,
                binary: false,
                utf8_valid: true,
                version: Some("h1".into()),
                readonly_reason: None,
            }));
            s.update_draft("ws1", "a.txt", "novo\n".into());
            assert!(s.save_draft("ws1", "a.txt").is_none());
            let d = s.draft_for("ws1", "a.txt").unwrap();
            assert!(!d.saving);
            assert!(d.error.as_deref().unwrap_or("").contains("Sem conexão"));

            s.connected = true;
            s.ui_privileged = false;
            assert!(s.save_draft("ws1", "a.txt").is_none());
            let d = s.draft_for("ws1", "a.txt").unwrap();
            assert!(!d.saving);
            assert!(d.error.as_deref().unwrap_or("").contains("canal privado"));
        });

        // 2) Desconexão limpa `saving`/`close_pending`/`closing_save_ids` preservando rascunho.
        store.update(cx, |s, cx| {
            s.ui_privileged = true;
            assert!(!s.begin_close_save());
            assert!(s.close_pending);
            assert!(s.draft_for("ws1", "a.txt").unwrap().saving);
            s.on_event(Event::Disconnected(Some("queda".into())), cx);
            assert!(!s.close_pending);
            assert!(s.closing_save_ids.is_empty());
            let d = s.draft_for("ws1", "a.txt").unwrap();
            assert!(!d.saving);
            assert!(d.save_id.is_none());
            assert_eq!(d.content, "novo\n");
            assert!(d.error.as_deref().unwrap_or("").contains("Desconectado"));
        });

        // 3) Erro de desserialização em `WsFileWrite` libera `saving` e aborta fechamento.
        store.update(cx, |s, _| {
            s.connected = true;
            s.ui_privileged = true;
            assert!(!s.begin_close_save());
            let req_id = s.next_id;
            s.on_message(json!({"jsonrpc": "2.0", "id": req_id, "result": {"inesperado": true}}));
            assert!(!s.close_pending);
            assert!(s.close_focus_target.is_some());
            let d = s.draft_for("ws1", "a.txt").unwrap();
            assert!(!d.saving);
            assert!(
                d.error
                    .as_deref()
                    .unwrap_or("")
                    .contains("Resposta inválida")
            );
        });

        // 4) `file_read` obsoleto após escrita NÃO marca falso conflito.
        store.update(cx, |s, _| {
            s.close_focus_target = None;
            let stale_seq = s.alloc_file_seq();
            s.next_id += 1;
            let stale_id = s.next_id;
            s.pending.insert(
                stale_id,
                Request::WsFile("ws1".into(), "a.txt".into(), stale_seq),
            );
            let save_id = s.save_draft("ws1", "a.txt").unwrap();
            s.apply_file_write_result(
                "ws1".into(),
                "a.txt".into(),
                "a.txt".into(),
                save_id,
                false,
                FileWriteResult::Saved {
                    path: "a.txt".into(),
                    version: "h2".into(),
                },
            );
            s.update_draft("ws1", "a.txt", "mais-uma\n".into());
            s.on_message(json!({
                "jsonrpc": "2.0",
                "id": stale_id,
                "result": {
                    "path": "a.txt",
                    "content": "v1\n",
                    "truncated": false,
                    "binary": false,
                    "utf8_valid": true,
                    "version": "h1"
                }
            }));
            assert_eq!(
                s.draft_for("ws1", "a.txt").unwrap().status,
                DraftStatus::Unsaved
            );
        });

        // 5) `begin_close_save` rastreia save já em voo e expõe erro síncrono em outro rascunho.
        store.update(cx, |s, _| {
            let in_flight = s.save_draft("ws1", "a.txt").unwrap();
            assert!(!s.begin_close_save());
            assert!(s.close_pending);
            assert!(s.closing_save_ids.contains(&in_flight));

            // Adiciona segundo rascunho > 512 KiB (erro síncrono).
            s.ws_file = Some(Arc::new(FileContent {
                path: "b.txt".into(),
                content: "ok\n".into(),
                truncated: false,
                binary: false,
                utf8_valid: true,
                version: Some("hb1".into()),
                readonly_reason: None,
            }));
            s.update_draft("ws1", "b.txt", "x".repeat(MAX_EDITOR_FILE_BYTES + 1));
            assert!(!s.begin_close_save());
            assert!(!s.close_pending);
            assert_eq!(s.close_focus_target, Some(("ws1".into(), "b.txt".into())));
            assert!(
                s.draft_for("ws1", "b.txt")
                    .unwrap()
                    .error
                    .as_deref()
                    .unwrap_or("")
                    .contains("512 KiB")
            );
        });

        // 6) Remover workspace com rascunhos é recusado sem perder rascunhos.
        store.update(cx, |s, cx| {
            s.error = None;
            s.remove_workspace("ws1".into(), true, cx);
            assert!(s.error.as_deref().unwrap_or("").contains("rascunhos"));
            assert!(s.workspaces.iter().any(|w| w.id == "ws1"));
            assert!(s.workspace_has_drafts("ws1"));
        });

        // 7) `refresh_review` / `Request::Reverted` relê arquivo ativo e sinaliza conflito se mudou.
        store.update(cx, |s, _| {
            s.selected_files.insert("ws1".into(), "a.txt".into());
            let _ = s.take_sent_messages();
            s.next_id += 1;
            let rev_id = s.next_id;
            s.pending.insert(rev_id, Request::Reverted);
            s.on_message(json!({"jsonrpc": "2.0", "id": rev_id, "result": {}}));
            let sent = s.take_sent_messages();
            let read_req = sent
                .iter()
                .find(|m| m["method"] == "workspace.file_read" && m["params"]["path"] == "a.txt")
                .expect("rollback deveria disparar workspace.file_read do arquivo ativo");
            let read_id = read_req["id"].as_u64().unwrap();
            s.on_message(json!({
                "jsonrpc": "2.0",
                "id": read_id,
                "result": {
                    "path": "a.txt",
                    "content": "rollback-disk\n",
                    "truncated": false,
                    "binary": false,
                    "utf8_valid": true,
                    "version": "h-rollback"
                }
            }));
            assert_eq!(
                s.draft_for("ws1", "a.txt").unwrap().status,
                DraftStatus::Conflict
            );
        });
    }

    #[gpui::test]
    fn opening_a_branch_asks_for_a_worktree_of_the_existing_branch(cx: &mut gpui::TestAppContext) {
        use gpui_kit::AppContext as _;
        let store = cx.new(Store::new);
        store.update(cx, |s, _| {
            s.connected = true;
            s.branches.insert("p".into(), vec![("feat/x".into(), None)]);
            s.take_sent_messages();
            s.workspace = Some("w1".into());
            s.switch_branch("p".into(), "feat/x".into());
            let sent = s.take_sent_messages();
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0]["method"], "workspace.switch_branch");
            assert_eq!(sent[0]["params"]["workspace_id"], "w1");
            assert_eq!(sent[0]["params"]["branch"], "feat/x");
        });
    }

    #[gpui::test]
    fn a_bot_state_change_reaches_the_bot_list(cx: &mut gpui::TestAppContext) {
        use gpui_kit::AppContext as _;
        let store = cx.new(Store::new);
        store.update(cx, |s, _| {
            let bot = Thread {
                id: "bot".into(),
                workspace_id: "main".into(),
                provider_id: "mock".into(),
                title: "Triagem".into(),
                mode: "ask".into(),
                state: AgentState::WaitingApproval,
            };
            s.threads = vec![bot.clone()];
            s.bot_threads = vec![bot];
            s.on_agent_event(json!({
                "thread_id": "bot", "kind": "state", "data": {"state": "idle"}
            }));
            assert_eq!(s.bot_threads[0].state, AgentState::Idle);
            assert_eq!(s.threads[0].state, AgentState::Idle);
        });
    }

    #[gpui::test]
    fn a_new_branch_is_one_more_conversation_of_the_same_project(cx: &mut gpui::TestAppContext) {
        use gpui_kit::AppContext as _;
        let store = cx.new(Store::new);
        store.update(cx, |s, _| {
            s.connected = true;
            let place = |id: &str, worktree| Workspace {
                id: id.into(),
                project_id: "p".into(),
                name: id.into(),
                branch: Some(id.into()),
                path: format!("/tmp/{id}"),
                is_worktree: worktree,
            };
            let thread = |id: &str, ws: &str| Thread {
                id: id.into(),
                workspace_id: ws.into(),
                provider_id: "mock".into(),
                title: id.into(),
                mode: "ask".into(),
                state: AgentState::Idle,
            };
            s.workspaces = vec![place("main", false), place("feat", true)];
            s.threads = vec![thread("a", "main"), thread("b", "feat")];
            for ws in ["main", "feat"] {
                s.workspace = Some(ws.into());
                let ids: Vec<_> = s.tabs().into_iter().map(|t| t.id).collect();
                assert_eq!(ids, ["a", "b"], "{ws}");
            }
        });
    }

    #[gpui::test]
    fn git_ci_fix_validates_the_checkout_and_sends_to_the_original_thread(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui_kit::AppContext as _;
        let store = cx.new(Store::new);
        store.update(cx, |s, _| {
            s.connected = true;
            s.ui_privileged = true;
            s.workspace = Some("ws-ci".into());
            let thread = Thread {
                id: "thr-ci".into(),
                workspace_id: "ws-ci".into(),
                provider_id: "mock".into(),
                title: "CI".into(),
                mode: "ask".into(),
                state: AgentState::Idle,
            };
            s.threads.push(thread.clone());
            let panel = s.git.entry("ws-ci".into()).or_default();
            panel.flow = Some(
                serde_json::from_value(json!({
                    "branch": "feature", "default_branch": "main", "head": "outdated",
                    "has_remote": true, "github": true, "published": true, "staged": 0,
                    "unpushed": 0, "ahead": 1,
                    "pr": {"number":7,"url":"https://github.com/o/r/pull/7","state":"OPEN",
                        "head":"abc","base":"main","checks_failed":1,"checks_pending":0}
                }))
                .unwrap(),
            );
            s.take_sent_messages();
            s.request_git_ci_fix(&thread);
            assert!(s.take_sent_messages().is_empty());

            s.git.get_mut("ws-ci").unwrap().flow.as_mut().unwrap().head = Some("abc".into());
            s.request_git_ci_fix(&thread);
            let sent = s.take_sent_messages();
            let request = sent
                .iter()
                .find(|m| m["method"] == "workspace.git_ci_prompt")
                .unwrap();
            assert_eq!(
                request["params"],
                json!({
                    "workspace_id":"ws-ci", "number":7, "branch":"feature", "head":"abc",
                })
            );
            s.workspace = Some("another".into());
            s.on_message(
                json!({"id":request["id"],"result":{"prompt":"Corrija o audit do PR #7."}}),
            );
            let sent = s.take_sent_messages();
            let prompt = sent.iter().find(|m| m["method"] == "acp.prompt").unwrap();
            assert_eq!(prompt["params"]["thread_id"], "thr-ci");
            assert_eq!(prompt["params"]["text"], "Corrija o audit do PR #7.");
        });
    }

    #[gpui::test]
    fn attention_recovers_questions_missed_before_chat_subscription(cx: &mut gpui::TestAppContext) {
        use gpui_kit::AppContext as _;
        let store = cx.new(Store::new);
        store.update(cx, |s, _| {
            let attention = |items| json!({
                "method": "attention.changed",
                "params": {"items": items},
            });
            let question = AttentionItem::new(AttentionKind::Question, "q1", "thr_flux");
            let _ = s.take_sent_messages();

            // O daemon publica Atenção mesmo sem assinatura de acp.event na conversa.
            s.on_message(attention(vec![question.clone()]));
            let sent = s.take_sent_messages();
            let request = sent.iter().find(|m| m["method"] == "acp.pending_questions")
                .expect("Atenção deve recuperar o seletor sem depender de question_opened");
            s.on_message(json!({
                "id": request["id"],
                "result": [{
                    "thread_id": "thr_flux",
                    "request_id": "q1",
                    "questions": [{"question": "Onde abrir?", "options": ["Janela", "Painel"], "multi_select": false}],
                }],
            }));
            assert_eq!(s.pending_questions["thr_flux"].request_id, "q1");

            s.on_message(attention(vec![question, AttentionItem::new(
                AttentionKind::Failure, "f1", "thr_other",
            )]));
            assert!(s.take_sent_messages().is_empty());

            s.on_message(attention(vec![]));
            let sent = s.take_sent_messages();
            assert_eq!(sent[0]["method"], "acp.pending_questions");
            s.on_message(json!({"id": sent[0]["id"], "result": []}));
            assert!(s.pending_questions.is_empty());
        });
    }

    #[gpui::test]
    fn assistant_memory_respects_ui_privilege_disconnect_and_late_threads(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui_kit::AppContext as _;
        let store = cx.new(Store::new);
        store.update(cx, |s, cx| {
            s.connected = true;
            s.ui_privileged = false;
            s.assistant_open = true;
            s.assistant_thread_id = Some("thr_flux".into());
            s.memories.push(MemoryEntry {
                id: "m1".into(),
                scope: MemoryScope::Global,
                project_id: None,
                content: "Privado".into(),
                confirmed: true,
                created_at: 1,
                updated_at: 1,
            });
            s.memory_error = Some("erro anterior".into());

            let _ = s.take_sent_messages();
            s.ui_privileged = true;
            s.prompt("thr_flux", "oi", &[]);
            let sent = s.take_sent_messages();
            assert_eq!(sent[0]["params"]["include_memory"], false);

            // 1) Sem ui_privileged, prompt do assistente não envia include_memory=true.
            s.set_memory_enabled(true, cx);
            s.ui_privileged = false;
            s.prompt("thr_flux", "oi", &[]);
            let sent = s.take_sent_messages();
            assert_eq!(sent[0]["method"], "acp.prompt");
            assert_eq!(sent[0]["params"]["include_memory"], false);
            assert_eq!(sent[0]["params"]["memory_explicit_projects_only"], true);

            // 2) Com ui_privileged, envia include_memory=true apenas para o assistente.
            s.ui_privileged = true;
            s.prompt("thr_flux", "oi", &[]);
            let sent = s.take_sent_messages();
            assert_eq!(sent[0]["params"]["include_memory"], true);
            assert_eq!(sent[0]["params"]["memory_explicit_projects_only"], true);
            s.prompt("thr_normal", "oi", &[]);
            let sent = s.take_sent_messages();
            assert_eq!(sent[0]["params"]["include_memory"], false);
            assert_eq!(sent[0]["params"]["memory_explicit_projects_only"], false);

            s.set_memory_enabled(false, cx);
            s.prompt("thr_flux", "oi", &[]);
            let sent = s.take_sent_messages();
            assert_eq!(sent[0]["params"]["include_memory"], false);
            assert_eq!(s.memories.len(), 1);

            // 3) Desconexão limpa memórias e erro de memória.
            s.on_event(Event::Disconnected(Some("caiu".into())), cx);
            assert!(s.memories.is_empty());
            assert!(s.memory_error.is_none());
            assert!(s.chats.is_empty());

            // 3b) Abrir assistente offline não insere Chat stub nem dispara RPC.
            s.threads = vec![Thread {
                id: "thr_flux".into(),
                workspace_id: "ws_host".into(),
                provider_id: "mock".into(),
                title: "Flux".into(),
                mode: "ask".into(),
                state: AgentState::Idle,
            }];
            let _ = s.take_sent_messages();
            assert!(!s.ensure_assistant_loaded());
            assert!(s.chats.is_empty());
            assert!(s.take_sent_messages().is_empty());

            // 4) Reconexão + Request::Threads com lista JÁ populada/inalterada ainda carrega história do assistente.
            s.connected = true;
            s.ui_privileged = true;
            s.workspace = Some("ws_other".into());
            let _ = s.take_sent_messages();
            s.next_id += 1;
            let req_id = s.next_id;
            s.pending.insert(req_id, Request::Threads);
            let handled = s.on_message(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": [{
                    "id": "thr_flux",
                    "workspace_id": "ws_host",
                    "provider_id": "mock",
                    "title": "Flux",
                    "mode": "ask",
                    "state": "idle"
                }]
            }));
            assert!(
                handled,
                "Request::Threads deve sinalizar atualização quando carregar assistente"
            );
            let sent = s.take_sent_messages();
            assert!(
                sent.iter().any(|m| m["method"] == "acp.thread_history"
                    && m["params"]["thread_id"] == "thr_flux"),
                "deveria carregar história do assistente ao receber threads: {sent:?}"
            );
        });
    }
}
