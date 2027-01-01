//! Única ponte com o daemon: transforma respostas e eventos em dados para as views.

pub(crate) mod browser;
pub mod browser_data;
mod chat;
pub mod computer;
pub mod dock;
mod drafts;
pub mod editor;
mod extensions;
pub mod git;
pub mod github;
mod library;
mod link;
mod replies;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use flux_protocol::{
    AgentState, AgentTool, AttentionItem, AttentionKind, ChatAttachment, ChatCommand, ConfigOption,
    CredentialRequest, CredentialResponse, CredentialStatus, FileContent, FileWriteResult,
    FollowupTask, Frame, MAX_EDITOR_FILE_BYTES, MemoryEntry, MemoryScope, OfficialPlugin,
    OrchestratorSpec, PluginBlockInstance, PluginInfo, PluginKeybindingSpec, PluginNotification,
    PluginState, PluginStatusItem, Project, Provider, ProviderUsage, QuestionRequest,
    QuestionResponse, QueuedPrompt, Run, SlotKind, SubagentInfo, TerminalInfo, Thread,
    VaultApprovalRequest, VaultAuditEntry, VaultBackendState, VaultBackendStatus, VaultEntry,
    VaultPolicy, Workspace, WorkspaceStatus, WorktreeApprovalRequest, tr, trf,
};
use futures::{FutureExt, StreamExt};
use gpui_kit::{ClipboardItem, Context, Task};
use serde_json::{Value, json};

use crate::blocks::review::{DiffRow, parse_unified_diff};

pub use self::chat::{
    Chat, Item, Pin, Step, Turn, format_compact_tokens, progress_notes, visible_items,
};
pub use self::editor::{DraftStatus, FileConflict, FileDraft, simple_line_diff, suggest_copy_path};
use self::link::{Event, Link};

/// Máximo de eventos do daemon aplicados antes de devolver a vez à tela.
const EVENT_BATCH: usize = 256;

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

/// Contas e modelo do Flux experimental. Os segredos nunca chegam ao app.
#[derive(Clone, Debug, Default, serde::Deserialize, PartialEq)]
#[serde(default)]
pub struct FluxStatus {
    pub connections: Vec<FluxAccount>,
    pub model: String,
}

#[derive(Clone, Debug, Default, serde::Deserialize, PartialEq)]
#[serde(default)]
pub struct FluxAccount {
    /// "chatgpt", "openai", "opencode", "opencode-go", "openkodo", "openrouter" ou "custom".
    pub id: String,
    pub email: String,
    pub base_url: String,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct ReserveChoice {
    pub provider: Option<String>,
    pub model: Option<String>,
    /// `"app"`, `"config"` ou nenhuma escolha ainda.
    pub source: Option<String>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct BotProfile {
    pub thread_id: String,
    pub role: String,
    pub instructions: String,
    pub memory: String,
}

// Mesmo pedido de repasse durante a vida do app, inclusive ao reabrir o painel.
type HandoffDraft = (String, String, String);

enum Request {
    ComputerStopped,
    /// Terminal novo que já recebe o comando digitado, sem Enter.
    CommandTerminal(String),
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
    Tools,
    Reserve,
    ComputerAlways,
    FluxStatus,
    FluxKey,
    Skills,
    Usage,
    AccountAdded,
    Threads,
    ThreadCreated,
    AssistantThreadCreated,
    NewSession(String),
    /// Bot criado pela tela, com o bicho escolhido.
    BotCreated {
        animal: String,
        /// Sem instruções: o bot começa entrevistando o usuário.
        interview: bool,
    },
    BotWork,
    BotWorkChanged(Option<(HandoffDraft, String)>),
    BotProfile,
    BotSaved,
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
    /// Conversa vazia mudou de pasta (branch escolhida).
    ThreadMoved(String),
    WsRemoved,
    /// Configuração relida a pedido do `@reload`.
    Reloaded,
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
    PluginSwap,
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
    GhOverview(String),
    GhDetail(github::GithubView),
    GhDiff(u64, String),
    GhLog(u64),
    GhAction,
    GhPrompt(String),
    GhWatch,
    Other,
}

/// Uma aba: conversa com um agente ou um terminal.
#[derive(Clone)]
pub struct Tab {
    pub id: String,
    pub title: String,
    pub state: AgentState,
    pub workspace_id: Option<String>,
    pub chat: bool,
    pub plugin: bool,
}

pub struct Store {
    pub computer: computer::ComputerState,
    pub gh: github::GithubPanel,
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
    /// Computer use ligado nas configurações; desligado, só pelo chip `@computer`.
    pub computer_always: bool,
    pub flux: FluxStatus,
    /// Conferindo a chave colada, e o motivo se o provedor recusou.
    pub flux_busy: bool,
    pub flux_error: Option<String>,
    /// Pendências informadas pelo daemon (`attention.*`).
    pub attention: Vec<AttentionItem>,
    pub attention_loaded: bool,
    /// O painel compara a branch inteira com a principal, não só o que falta enviar.
    pub review_branch: bool,
    /// Quando cada conversa terminou a última rodada, para a piscada do indicador.
    pub finished_at: HashMap<String, Instant>,
    /// Comando a rodar num terminal da worktree que está sendo criada.
    pub pending_setup: Option<String>,
    /// `(janela em foco, flutuante disponível, terminal focado)` já informado ao daemon.
    presence: (bool, bool, Option<String>),
    /// Mostrar notificação e tocar som; o daemon é quem avisa.
    notify: (bool, bool),
    pub error: Option<String>,
    pub projects: Vec<Project>,
    pub workspaces: Vec<Workspace>,
    pub terminals: Vec<TerminalInfo>,
    pub providers: Vec<Provider>,
    /// CLIs de agentes: o que está instalado, em andamento ou desatualizado.
    pub agents: Vec<AgentTool>,
    /// A primeira lista de projetos já chegou.
    pub projects_loaded: bool,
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
    /// `(conversa, bicho, entrevistar)` do bot recém-criado, esperando a tela adotar.
    pub created_bot: Option<(String, String, bool)>,
    /// Perfil do bot que está sendo editado.
    pub bot_profile: Option<BotProfile>,
    /// A última edição foi aceita; a tela fecha o formulário.
    pub bot_saved: bool,
    pub bot_work: Option<flux_protocol::BotWork>,
    pub bot_work_watch: Option<String>,
    pub bot_work_error: Option<String>,
    bot_work_form_rpc: Option<u64>,
    pub bot_work_form_result: Option<(u64, Result<(), String>)>,
    bot_work_handoff_keys: HashMap<HandoffDraft, String>,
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
    /// Bots que usam o BrowserOS neo no lugar do navegador do Flux.
    pub bot_neo: HashMap<String, bool>,
    pub ws_files: Arc<Vec<String>>,
    pub ws_diff_rows: Arc<Vec<DiffRow>>,
    /// O relógio da escrita está rodando.
    pacing: bool,
    /// Worktree em que o agente de cada conversa está, quando não é a pasta do projeto.
    pub agent_places: HashMap<String, flux_protocol::AgentPlace>,
    pub ws_diff_path: Option<String>,
    diff_seq: u64,
    pub ws_file: Option<Arc<FileContent>>,
    /// Workspace ao qual `ws_file` pertence.
    pub ws_file_ws: Option<String>,
    /// Último erro ao carregar o arquivo selecionado.
    pub ws_file_error: Option<String>,
    /// Último arquivo aberto em cada workspace (`workspace_id -> rel_path`).
    pub selected_files: HashMap<String, String>,
    /// A árvore de arquivos está na frente do arquivo aberto.
    pub browsing_files: bool,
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
    pressed_link: Option<(String, u16, i32, String)>,
    /// O botão de dividir pediu um terminal para o painel novo.
    filling_pane: bool,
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

/// O Flux experimental sem conta guarda só o "effort": continua pedindo até vir a lista.
fn has_models(options: Option<&Vec<ConfigOption>>, provider: &str) -> bool {
    options.is_some_and(|o| provider != "flux" || o.iter().any(|o| o.category == "model"))
}

impl Store {
    /// A lista guardada ainda não tem exatamente as contas ligadas no Flux experimental.
    pub(crate) fn flux_models_outdated(&self) -> bool {
        let listed: std::collections::BTreeSet<&str> = self
            .flux_model_choices()
            .into_iter()
            .flatten()
            .filter_map(|c| c.value.split_once(':').map(|(account, _)| account))
            .collect();
        let connected = self
            .flux
            .connections
            .iter()
            .map(|a| a.id.as_str())
            .collect();
        listed != connected
    }

    fn flux_model_choices(&self) -> Option<&Vec<flux_protocol::ConfigChoice>> {
        let options = self.model_cache.get("flux")?;
        Some(&options.iter().find(|o| o.category == "model")?.options)
    }

    /// Uma conversa aberta antes de ligar outra conta guarda a lista antiga: troca pela atual,
    /// sem mexer no modelo escolhido.
    pub(crate) fn refresh_flux_choices(&self, options: &mut [ConfigOption]) {
        if self.flux_models_outdated() {
            return;
        }
        let model = options.iter_mut().find(|o| o.category == "model");
        if let (Some(model), Some(choices)) = (model, self.flux_model_choices()) {
            model.options = choices.clone();
        }
    }

    pub fn new(cx: &mut Context<Self>) -> Self {
        let (link, mut events) = Link::start();
        let receive = cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                // O que já chegou entra junto: observadores e redesenho rodam uma vez só.
                if this
                    .update(cx, |store, cx| {
                        store.on_event(event, cx);
                        for _ in 1..EVENT_BATCH {
                            let Some(Some(event)) = events.next().now_or_never() else {
                                break;
                            };
                            store.on_event(event, cx);
                        }
                    })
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
            gh: Default::default(),
            side_threads: HashMap::new(),
            ui_privileged: false,
            reserve: ReserveChoice::default(),
            computer_always: false,
            flux: FluxStatus::default(),
            flux_busy: false,
            flux_error: None,
            error: None,
            projects: Vec::new(),
            workspaces: Vec::new(),
            terminals: Vec::new(),
            providers: Vec::new(),
            agents: Vec::new(),
            projects_loaded: false,
            skills: Vec::new(),
            orchestrators: Vec::new(),
            thread_orchestrators: HashMap::new(),
            preferred_orchestrator: None,
            assistant_thread_id: None,
            bot_threads: Vec::new(),
            created_bot: None,
            bot_profile: None,
            bot_saved: false,
            bot_work: None,
            bot_work_watch: None,
            bot_work_error: None,
            bot_work_form_rpc: None,
            bot_work_form_result: None,
            bot_work_handoff_keys: HashMap::new(),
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
            bot_neo: HashMap::new(),
            ws_files: Arc::new(Vec::new()),
            ws_diff_rows: Arc::new(Vec::new()),
            pacing: false,
            agent_places: Default::default(),
            ws_diff_path: None,
            diff_seq: 0,
            ws_file: None,
            ws_file_ws: None,
            ws_file_error: None,
            selected_files: HashMap::new(),
            browsing_files: false,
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
            computer: Default::default(),
            pending_questions: HashMap::new(),
            attention: Vec::new(),
            attention_loaded: false,
            review_branch: false,
            finished_at: HashMap::new(),
            pending_setup: None,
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
            pressed_link: None,
            filling_pane: false,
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
            if let Some(id) = self.bot_work_watch.clone() {
                self.call(Request::BotWork, "acp.bot_work", json!({"thread_id":id}));
            }
            self.call(Request::Projects, "project.list", json!({}));
            self.call(Request::Workspaces, "workspace.list", json!({}));
            self.terminal_list_seq = self.terminal_list_seq.wrapping_add(1);
            let seq = self.terminal_list_seq;
            self.call(Request::Terminals(seq), "terminal.list", json!({}));
            self.call(Request::Threads, "acp.thread_list", json!({}));
            self.call(Request::FluxStatus, "acp.flux_status", json!({}));
            // O login termina no navegador: só perguntando de novo se sabe que deu certo.
            if self.login_terminal.is_some() || self.agents.iter().any(|a| a.busy) {
                self.call(Request::Tools, "tools.list", json!({}));
            }
            if self.providers.iter().any(|p| {
                p.available
                    && (!has_models(self.model_cache.get(&p.id), &p.id)
                        || (p.id == "flux" && self.flux_models_outdated()))
            }) {
                self.call(Request::Providers, "acp.providers", json!({}));
            }
        }
    }

    /// Solta o texto recebido aos poucos; o relógio só roda enquanto há o que mostrar.
    fn keep_pacing(&mut self, cx: &mut Context<Self>) {
        if cx.reduce_motion() {
            self.chats.values_mut().for_each(Chat::reveal_all);
            return;
        }
        if self.pacing || !self.chats.values().any(Chat::has_backlog) {
            return;
        }
        self.pacing = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(crate::motion::CONTINUOUS_ANIM_MS))
                    .await;
                let more = this.update(cx, |store, cx| {
                    let mut moved = false;
                    for chat in store.chats.values_mut() {
                        moved |= chat.pace();
                    }
                    store.pacing = moved;
                    if moved {
                        cx.notify();
                    }
                    moved
                });
                if !matches!(more, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Pede ao daemon tudo o que a interface mostra.
    pub(crate) fn load_all(&mut self) {
        self.load_reserve();
        self.call(Request::ComputerAlways, "computer.always_get", json!({}));
        self.call(Request::Attention, "attention.list", json!({}));
        self.send_presence();
        self.call(Request::Providers, "acp.providers", json!({}));
        self.call(Request::Tools, "tools.list", json!({"check": true}));
        self.call(
            Request::Skills,
            "acp.skills",
            json!({"workspace_id": self.workspace}),
        );
        self.call(Request::Plugins, "plugin.list", json!({}));
        // Avisa de versões novas sem esperar a pessoa abrir a tela de Plugins.
        self.github_check();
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
    }

    /// Botão "Parar" do controle da tela.
    pub fn computer_stop(&mut self) {
        self.call(Request::ComputerStopped, "computer.stop", json!({}));
    }

    /// `@reload`: o daemon relê configuração, plugins e orquestradores e a
    /// interface busca tudo de novo. Os agentes continuam trabalhando.
    pub fn reload(&mut self) {
        self.error = None;
        self.git.clear();
        self.call(Request::Reloaded, "daemon.reload_config", json!({}));
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        let changed = match event {
            Event::Connected { privileged } => {
                self.connected = true;
                self.ui_privileged = privileged;
                self.error = None;
                self.load_all();
                true
            }
            Event::Disconnected(error) => {
                self.connected = false;
                self.github_busy = false;
                self.ui_privileged = false;
                self.error = error;
                if let Some(id) = self.bot_work_form_rpc.take() {
                    self.bot_work_form_result = Some((id, Err(tr!(
                        "Conexão perdida antes da confirmação. Ao tentar o mesmo repasse, ele não será duplicado.",
                        "Connection lost before confirmation. Retrying the same handoff will not duplicate it."
                    ).into())));
                }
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
        self.keep_pacing(cx);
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
        if kind == "computer" {
            self.computer.apply(&id, &params["data"]);
            return;
        }
        // Rede de segurança: fim de resposta sempre tira o aviso.
        if kind == "turn_finished" {
            self.computer.forget(&id);
        }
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
            let mut finished = false;
            for thread in self.threads.iter_mut().chain(self.bot_threads.iter_mut()) {
                if thread.id == id {
                    // Só quem estava em andamento pisca; repetir `done` não conta.
                    finished |= state == AgentState::Done
                        && !matches!(thread.state, AgentState::Idle | AgentState::Done);
                    thread.state = state;
                    found = true;
                }
            }
            if finished {
                self.finished_at.insert(id.clone(), Instant::now());
                // O agente pode ter enviado commits ou aberto um PR.
                self.gh.invalidate();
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
            chat.apply_live(kind, turn, &params["data"]);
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
        self.in_selected_project(self.all_tabs())
    }

    fn in_selected_project(&self, all: Vec<Tab>) -> Vec<Tab> {
        let project = self.project_of(self.workspace.as_deref());
        all.into_iter()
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
            .and_then(|id| self.tab_workspace(id))
            .or_else(|| self.workspace.clone())
    }

    /// Local da aba `id`, sem montar a lista inteira; mesma ordem de [`Self::all_tabs`].
    fn tab_workspace(&self, id: &str) -> Option<String> {
        if let Some(thread) = self.threads.iter().find(|t| t.id == id) {
            return Some(thread.workspace_id.clone());
        }
        if let Some(term) = self.terminals.iter().find(|t| {
            t.id == id
                && self.login_terminal.as_deref() != Some(id)
                && !self.is_sidebar_terminal(id)
        }) {
            return term.workspace_id.clone();
        }
        self.docked(dock::Place::Tab)
            .into_iter()
            .find(|b| b.id == id)
            .and_then(|b| b.workspace_id)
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
        let ws_tabs = self.in_selected_project(all.clone());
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
    pub(crate) fn focus_new_tab(&mut self, id: &str, workspace_id: Option<String>) {
        self.workspace = workspace_id;
        self.preferred_active = None;
        // Só o botão de dividir divide: abrir algo novo usa o painel focado.
        let filling = std::mem::take(&mut self.filling_pane);
        if !filling {
            // A conta de painéis pode sobrar de outro projeto; vale o que já estava na tela.
            let shown = self.visible().iter().filter(|v| *v != id).count();
            self.pane_count = shown.clamp(1, 4) as u8;
        }
        let current = self.visible();
        if !current.iter().any(|v| v == id) {
            let mut slots = current;
            // O painel que o botão acabou de abrir recebe a aba; senão ela toma o lugar da focada.
            if slots.len() < usize::from(self.pane_count) {
                slots.push(id.to_owned());
            } else {
                replace_focused_slot(&mut slots, self.focused.as_deref(), id);
            }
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

    /// Outra worktree em que a conversa em foco trabalha; é o que o painel mostra.
    pub(crate) fn review_dir(&self) -> Option<String> {
        let place = self.ws_status.agent.as_ref()?;
        (Some(&place.thread_id) == self.focused.as_ref()).then(|| place.path.clone())
    }

    /// Parâmetros de um pedido sobre o que o painel está mostrando.
    pub(crate) fn panel_params(&self, ws: &str) -> Value {
        let mut params = json!({"workspace_id": ws});
        if let Some(dir) = self.review_dir() {
            params["dir"] = json!(dir);
        }
        params
    }

    fn status_params(&self, ws: &str) -> Value {
        let mut params = json!({"workspace_id": ws, "agent_thread": self.focused});
        if self.review_branch {
            params["scope"] = json!("branch");
        }
        params
    }

    /// Troca entre as duas visões do painel.
    pub fn set_review_branch(&mut self, branch: bool) {
        if self.review_branch != branch {
            self.review_branch = branch;
            self.ws_diff_rows = Arc::new(Vec::new());
            self.refresh_review();
        }
    }

    pub fn refresh_review(&mut self) {
        let Some(ws) = self.focused_workspace() else {
            return;
        };
        let params = self.status_params(&ws);
        self.call(Request::WsStatus(ws.clone()), "workspace.status", params);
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
        self.poll_github();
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
        let params = self.status_params(&ws);
        self.call(Request::WsStatus(ws), "workspace.status", params);
        self.select_diff_file(self.ws_diff_path.clone());
    }

    pub fn select_diff_file(&mut self, path: Option<String>) {
        let Some(ws) = self.focused_workspace() else {
            return;
        };
        let mut params = self.panel_params(&ws);
        if let Some(rel) = &path {
            params["path"] = json!(rel);
        }
        if self.review_branch {
            params["scope"] = json!("branch");
        }
        self.diff_seq = self.diff_seq.wrapping_add(1);
        self.call(
            Request::WsDiff(path, self.diff_seq),
            "workspace.diff",
            params,
        );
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

    /// Roda o comando de preparação num terminal da worktree, à vista do usuário.
    pub(crate) fn run_setup(&mut self, workspace_id: &str, setup: &str) {
        // Shell de login: encontra ferramentas instaladas no perfil (nvm, cargo).
        let command = if cfg!(windows) {
            vec!["cmd".to_owned(), "/C".to_owned(), setup.to_owned()]
        } else {
            let shell = std::env::var("SHELL").unwrap_or_else(|_| "sh".into());
            vec![shell, "-lc".to_owned(), setup.to_owned()]
        };
        let params = json!({"workspace_id": workspace_id, "command": command});
        self.call(Request::Created, "terminal.create", params);
    }

    /// Busca o que há de novo no remoto e lê as branches outra vez.
    pub fn fetch_branches(&mut self, project_id: String) {
        self.call(
            Request::Branches(project_id.clone()),
            "workspace.branches",
            json!({"project_id": project_id, "fetch": true}),
        );
    }

    /// Branches do projeto, locais e remotas.
    pub fn refresh_branches(&mut self, project_id: String) {
        self.call(
            Request::Branches(project_id.clone()),
            "workspace.branches",
            json!({"project_id": project_id}),
        );
    }

    /// Onde uma conversa ainda sem mensagem vai trabalhar: a `branch` numa
    /// worktree ou, sem ela, a pasta do projeto.
    pub fn set_thread_branch(&mut self, thread_id: &str, branch: Option<String>) {
        self.call(
            Request::ThreadMoved(thread_id.to_owned()),
            "acp.thread_set_branch",
            json!({"thread_id": thread_id, "branch": branch}),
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

    /// Abre ou recolhe o cartão de etapas de um turno.
    pub fn flip_steps(&mut self, thread: &str, number: u32) {
        let Some(chat) = self.chats.get_mut(thread) else {
            return;
        };
        if let Some(turn) = chat.turns.iter_mut().find(|t| t.number == number) {
            turn.steps_flipped = !turn.steps_flipped;
            chat.steps_toggled = Some(std::time::Instant::now());
            chat.version += 1;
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
        // O erro era da conversa anterior; não acompanha a troca.
        self.error = None;
        let prev_ws = self.focused_workspace();
        let place = |s: &Self| {
            let id = s.focused.as_ref()?;
            s.agent_places.get(id).map(|p| p.path.clone())
        };
        let prev_place = place(self);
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
        // Conversas da mesma pasta podem estar trabalhando em worktrees diferentes.
        if self.focused_workspace() != prev_ws || place(self) != prev_place {
            self.reset_review_for_workspace();
        }
        cx.notify();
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
        // A menção liga o neo no daemon: o botão do bot precisa reler.
        if flux_protocol::neo_mention(text) && self.bot_access.remove(id).is_some() {
            self.ensure_bot_access(id);
        }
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

    pub(crate) fn thread_workspace(&self, id: &str) -> Option<String> {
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

    pub fn command_terminal(&mut self, workspace: &str, command: String) {
        let params = json!({"workspace_id": workspace});
        self.call(Request::CommandTerminal(command), "terminal.create", params);
    }

    pub fn unpin(&mut self, thread: &str, kind: &str, value: &str) {
        let params = json!({"thread_id": thread, "kind": kind, "value": value});
        if let Some(chat) = self.chats.get_mut(thread) {
            chat.apply("unpin", 0, &params);
        }
        self.call(Request::Other, "acp.unpin", params);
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

    /// Cada clique mostra um painel a mais, até 4; depois volta a um. Conta o que está na
    /// tela: abas de outros projetos não enchem os painéis deste.
    pub fn toggle_split(&mut self, cx: &mut Context<Self>) {
        let shown = self.visible().len().max(1) as u8;
        if shown >= 4 {
            self.pane_count = 1;
        } else {
            self.pane_count = shown + 1;
            // Sem aba sobrando no projeto, o painel novo abre com um terminal.
            if self.tabs().len() < usize::from(self.pane_count) {
                self.filling_pane = true;
                self.new_terminal();
            }
        }
        self.sync_visible();
        self.mark_prefs_dirty();
        cx.notify();
    }

    pub fn install_agent(&mut self, id: &str) {
        self.call(Request::Tools, "tools.install", json!({"id": id}));
    }

    pub fn update_agent(&mut self, id: &str) {
        self.call(Request::Tools, "tools.update", json!({"id": id}));
    }

    pub fn cancel_agent(&mut self, id: &str) {
        self.call(Request::Tools, "tools.cancel", json!({"id": id}));
    }

    /// Abre o login da própria CLI num terminal embutido.
    pub fn login_agent(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(command) = self
            .agents
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.login_command.clone())
            .filter(|c| !c.is_empty())
        else {
            return;
        };
        self.close_login_terminal(cx);
        let params = json!({"workspace_id": self.workspace, "command": command});
        self.call(Request::LoginTerminal, "terminal.create", params);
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

    /// Botão apertado sobre um endereço do terminal.
    pub fn press_link(&mut self, id: &str, at: CellAt, url: Option<String>) {
        self.pressed_link = url.map(|url| (id.to_owned(), at.0, at.1, url));
    }

    /// Solto na mesma célula é um clique; em outra, era uma seleção.
    pub fn release_link(&mut self, id: &str, at: CellAt, cx: &mut Context<Self>) {
        if self.pressed_link.as_ref().is_none_or(|p| p.0 != id) {
            return;
        }
        if let Some((_, col, row, url)) = self.pressed_link.take()
            && (col, row) == (at.0, at.1)
        {
            self.open_url(&url, cx);
        }
    }

    /// No navegador do Flux quando ele está ligado; senão, no do sistema.
    pub fn open_url(&mut self, url: &str, cx: &mut Context<Self>) {
        let web = ["http:", "https:", "file:"]
            .iter()
            .any(|scheme| url.starts_with(scheme));
        if web && self.connected && self.browser_live() {
            self.open_browser_temp();
            self.browser_navigate("open", url);
            cx.notify();
        } else {
            cx.open_url(url);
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
mod tests;
